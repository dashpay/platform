//! Submission-side orchestration shared across asset-lock-funded
//! flows (identity registration, identity top-up, platform-address
//! funding, and shielded funding).
//!
//! The asset-lock acquisition pipeline (build tx → wait IS/CL) lives
//! in [`crate::wallet::asset_lock::build`] /
//! [`crate::wallet::asset_lock::sync`]. This module holds the *next*
//! layer: turning a funding-source choice into a usable
//! `(AssetLockProof, DerivationPath, OutPoint)` triple, and the
//! Platform-side retry policy applied to whatever ST consumes that
//! triple.
//!
//! Two pieces here:
//!
//! - [`submit_with_cl_height_retry`] — re-exported from
//!   `dash_sdk::platform::transition::asset_lock_submission`: the
//!   retry-on-10506 wrapper that bumps `user_fee_increase` between
//!   attempts so Tenderdash's invalid-tx hash cache (24h on
//!   mainnet/testnet) can't silently drop resubmits.
//! - [`AssetLockManager::resolve_funding_with_is_timeout_fallback`] —
//!   maps an [`AssetLockFunding`] choice to a [`FundingResolution`]
//!   that the caller can drive into an IS→CL retry when the IS-lock
//!   timed out.
//!
//! Both are funding-target-agnostic: the caller passes the
//! `AssetLockFundingType` + destination index (identity_index for
//! identity flows, address index for address-funding flows) into
//! the resolver, and supplies its own ST submission closure to the
//! retry helper. The constants here pin the same timeouts across
//! every flow so register / top-up / address-fund can't drift apart
//! on their CL fallback or retry-budget windows.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::changeset::AssetLockRecipient;
use dashcore::OutPoint;
use dpp::address_funds::{validate_credited_address_types, PlatformAddress};
use dpp::consensus::basic::state_transition::StateTransitionNotActiveError;
use dpp::prelude::{AssetLockProof, Identifier};
use dpp::state_transition::StateTransitionType;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::{PlatformVersion, PLATFORM_VERSIONS};
use key_wallet::bip32::DerivationPath;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

pub(crate) use dash_sdk::platform::transition::asset_lock_submission::{
    needs_chain_lock_proof, submit_with_cl_height_retry,
};
use dash_sdk::platform::transition::put_settings::PutSettings;

use crate::broadcaster::TransactionBroadcaster;
use crate::error::{is_asset_lock_already_consumed, sdk_payment_delivery, PlatformWalletError};
use crate::wallet::asset_lock::manager::AssetLockManager;
use crate::wallet::asset_lock::sync::tracking::TrackedResumeMetadata;
use crate::wallet::asset_lock::AssetLockOperationContext;
use crate::PaymentDelivery;

use super::build::{AssetLockBuildAmount, AssetLockBuiltObserver};

// ---------------------------------------------------------------------------
// Timeout policy
// ---------------------------------------------------------------------------

/// Bounded ChainLock wait used *only* by the shielded seed pool, where a
/// `FinalityTimeout` is a deliberate pacing signal — rapid back-to-back
/// batches chain unconfirmed L1 change outputs, and around core's
/// unconfirmed-ancestor depth limit IS/CL proofs stop arriving until a
/// block lands; the seed pool catches the timeout, pauses, and resumes
/// the tracked lock (see `shielded/seed_pool.rs`).
///
/// The user-facing funding flows (identity registration / top-up,
/// platform-address top-up, and user-initiated shielded funding) do NOT
/// use this: they wait for a ChainLock **indefinitely**
/// (`upgrade_to_chain_lock_proof(None)`), because a ChainLock is
/// deterministic finality that will eventually cover any broadcast
/// asset-lock tx — so a broadcast lock is *pending*, never *failed*.
/// That wait does not hinge on the funding record being promoted: for a
/// record without a height it looks the transaction's block up and checks it
/// against the SPV header chain on every lock event and periodic re-check
/// (see `sync::locate`), so it ends once the transaction is locatable.
///
/// Only the shielded seed pool consumes this, so it is `shielded`-gated
/// to avoid a dead-code warning in builds without that feature.
#[cfg(feature = "shielded")]
pub(crate) const CL_FALLBACK_TIMEOUT: Duration = Duration::from_secs(180);

/// Bounded ChainLock wait for the **already-consumed reconciliation** path
/// ([`AssetLockManager::reconcile_asset_lock_submit_result`]).
///
/// Reconciliation is not a funding flow, so the "a ChainLock always
/// eventually arrives, therefore wait forever" reasoning behind
/// `upgrade_to_chain_lock_proof(None)` does not transfer to it. The
/// operation Platform was asked to perform has already terminated with an
/// unauthenticated `already consumed` report; the ChainLock is wanted only
/// as *evidence to durably record alongside that report*, and the caller is
/// blocked the whole time it is being fetched.
///
/// Every production call site reaches this through an FFI entry point that
/// drives the future with `runtime().block_on(...)`, so an unbounded wait
/// here does not merely delay a result — it pins the host thread that made
/// the call. The realistic trigger is routine: an IS-locked lock consumed
/// seconds after broadcast reports `already consumed` while its ChainLock
/// is still ~2.5 minutes out, and never arrives at all when the device is
/// offline or SPV is not connected.
///
/// On expiry the reconciliation still returns the typed
/// [`PlatformWalletError::AssetLockAlreadyConsumed`] — the code-24 signal
/// hosts branch on — having simply failed to attach the chain proof. The
/// typed error is what matters to the host; the proof is retained only
/// when the ChainLock is reachable inside the bound.
pub(crate) const RECONCILIATION_CHAIN_LOCK_TIMEOUT: Duration = Duration::from_secs(180);

/// Bounded proof wait applied after a resume re-broadcast came back
/// `MaybeSent` (see `sync::recovery::resume_asset_lock`).
///
/// The unbounded `wait_for_proof(None)` used by the funding flows is
/// justified by the transaction being *known* broadcast — finality is then
/// only a matter of time. A `MaybeSent` verdict does not establish that:
/// `DapiBroadcaster` classifies every failure as `MaybeSent`, and the SPV
/// broadcaster reports `Rejected` only for `NotConnected`, so a genuinely
/// rejected transaction is indistinguishable from an accepted one. Waiting
/// without a bound on that signal converts a ~30s broadcast failure into a
/// permanent hang at the `resume_asset_lock(.., None)` call sites.
///
/// Sized to comfortably cover a ChainLock (~2.5 min) so a transaction that
/// really was accepted still resolves inside the bound; on expiry the
/// caller gets `TransactionBroadcastUnconfirmed`, the same verdict an
/// immediate give-up would report.
pub(crate) const UNCONFIRMED_BROADCAST_PROOF_TIMEOUT: Duration = Duration::from_secs(180);

// ---------------------------------------------------------------------------
// Funding choice
// ---------------------------------------------------------------------------

/// How to source the asset lock funding for an asset-lock-funded
/// Platform operation (identity registration, identity top-up,
/// platform-address funding).
///
/// Resolved by [`AssetLockManager::resolve_funding_with_is_timeout_fallback`]
/// into an `(AssetLockProof, DerivationPath, OutPoint)` triple that
/// the `_with_signer` SDK methods can consume. The `OutPoint` is
/// retained for cleanup (so the tracked-asset-lock row can be removed
/// on success) and for IS→CL fallback (so the consumed lock can be
/// looked up by outpoint when the IS proof times out or is rejected).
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
    /// The asset lock must already be tracked by the
    /// [`AssetLockManager`]. The manager resumes from whatever stage
    /// the lock is at (built, broadcast, IS-locked, or chain-locked)
    /// and re-derives the credit-output derivation path; the
    /// signer-driven submission path then passes that path back to
    /// the same signer when constructing the consuming state
    /// transition.
    FromExistingAssetLock {
        /// The outpoint identifying the tracked asset lock (txid + output index).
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
}

/// Crate-private authority a caller holds over a tracked lock whose funding
/// role differs from the operation about to consume it. Not part of
/// [`AssetLockFunding`] so the public enum and every FFI/JNI caller keep their
/// shape; only crate entry points that opt in by function name pass anything
/// but [`ExistingLockAuthority::RoleMatch`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExistingLockAuthority {
    /// The tracked role must satisfy `validate_existing_asset_lock_role`
    /// (or the explicit invitation-reclaim authorization).
    RoleMatch,
    /// Additionally admits an `AssetLockShieldedAddressTopUp` lock consumed
    /// as an `AssetLockAddressTopUp`: recovering the remaining credit value
    /// Platform left on a shielded-funding lock into Platform addresses. A
    /// lock that belongs to a wallet drain (it carries an operation id), or
    /// that this wallet did not build (it carries no recorded shielded
    /// recipient), is not admitted.
    ShieldedRemainderToAddresses,
}

// ---------------------------------------------------------------------------
// Funding resolution outcome
// ---------------------------------------------------------------------------

/// Outcome of resolving an [`AssetLockFunding`] to a concrete
/// asset-lock proof + derivation path.
///
/// `tracked_out_point` is always `Some` — every `AssetLockFunding`
/// variant produces a lock tracked by this wallet's `AssetLockManager`
/// (the now-removed `UseAssetLock` variant was the only one that set
/// it to `None`, and its absence broke both the IS-timeout and the
/// IS-rejection fallback paths because they need the tracked entry to
/// drive `upgrade_to_chain_lock_proof`). The outpoint drives IS→CL
/// fallback (look up the lock by outpoint) and cleanup (remove the
/// lock on Platform success). Kept as `Option<OutPoint>` for now so
/// future variants without lifecycle tracking can be added without
/// reshaping `FundingResolution`; today every code path that
/// constructs it passes `Some`.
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

// ---------------------------------------------------------------------------
// Free helpers
// ---------------------------------------------------------------------------

/// Extract the outpoint from an asset lock proof. Total over the
/// `AssetLockProof` enum — neither variant can fail to produce an
/// outpoint (Instant: derived from embedded tx + output index;
/// Chain: carried directly as `out_point`).
///
/// Free function (not an `AssetLockManager` method) because it has
/// no dependency on the manager's state and the manager is generic
/// over its broadcaster `B`, which would force callers into explicit
/// turbofish.
pub(crate) fn out_point_from_proof(proof: &AssetLockProof) -> OutPoint {
    match proof {
        AssetLockProof::Instant(instant) => {
            OutPoint::new(instant.transaction().txid(), instant.output_index())
        }
        AssetLockProof::Chain(chain) => chain.out_point,
    }
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    /// Refuses, before `funding` is resolved, an asset-lock-funded request for a transition of
    /// `transition_type` crediting `credited_addresses` that Platform would refuse for one of
    /// them. Platform refuses it when it decodes or structure-checks the transition, which
    /// happens only once the asset lock exists; found there, a lock this call put on the network
    /// would hold its coins with nothing to credit them to.
    ///
    /// Two facts of dpp's decide it at a protocol version: whether every address is of a type
    /// that version has ([`PlatformAddress::initial_protocol_version`], from 16 for the
    /// post-quantum types), and whether [`validate_credited_address_types`] accepts them all
    /// (from 16 no `P2pkh` or `P2sh` address).
    ///
    /// The rule is asked first at the SDK's version, the one the transition is built and
    /// checked at, with no round trip. That version need not be the network's, and can be on
    /// either side of it: an unpinned SDK starts at its network's floor and moves only when a
    /// verified answer shows a newer version, and a pinned one never moves, so one pinned at
    /// 16 can face a network still at 15. So when this call may put a Core lock on the network
    /// ([`Self::may_send_core_lock`]) and any credited address is one whose validity a protocol
    /// version this build knows can decide ([`validity_depends_on_network_version`]), both
    /// facts are asked at the version a verified answer obtained for this request shows the
    /// network runs ([`dash_sdk::Sdk::network_protocol_version_now`]: one proved query, past
    /// the SDK's probe hold, which can outlast the epoch it proved), whatever the SDK's own
    /// version. Without such an answer the request is refused with the SDK's error, as
    /// [`PlatformWalletError::Sdk`].
    ///
    /// Every address type this build has is such an address: a `P2pkh` or `P2sh` address is
    /// refused from 16, and a post-quantum one exists only from 16. In practice every request
    /// crediting a P2PKH, P2SH or post-quantum address therefore costs one proved query before
    /// a fresh or re-sent lock; only a request crediting no address, or one that sends no Core
    /// lock, makes no round trip.
    ///
    /// A refusal is the consensus error Platform gives, as [`PlatformWalletError::Sdk`]:
    /// [`StateTransitionNotActiveError`] for an address of a type the version lacks, and the
    /// rule's
    /// [`DeprecatedPlatformAddressTypeError`](dpp::consensus::basic::state_transition::DeprecatedPlatformAddressTypeError)
    /// for one it refuses. Every refusal is classed by
    /// [`AssetLockFunding::refused_before_funding`]: `NotSent` for a fresh lock, of which
    /// nothing was built or sent, and never `NotSent` for a resume, whose row stays as it was.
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

    /// Whether resolving `funding` may put a Core lock on the network: it builds one (every
    /// variant but [`AssetLockFunding::FromExistingAssetLock`]), or it resumes a tracked lock
    /// whose row still needs a send, `Built` or `Broadcast` ([`Self::status_needing_a_send`]).
    /// That resume broadcasts the Core transaction, which no earlier attempt may have got onto
    /// the network. The row's status decides, so a `Built` row whose record already holds a
    /// proof counts too. A resume of a row that holds its proof, is consumed or is not tracked
    /// sends no Core transaction.
    ///
    /// The one answer to that question, for a request's check of the addresses it credits
    /// ([`Self::refuse_uncreditable_addresses_before_funding`]) and for a catch-up's check of
    /// what its lock's payment can credit ([`Self::refuse_uncreditable_catch_up_send`]).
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
    ///
    /// For a funded flow that must hold a lock to an amount before this resume relays it:
    /// identity registration refuses such a lock below what its keys need.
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
        // One local record check, never a wait: the probe the resume itself starts with.
        if self
            .wait_for_proof(out_point, Some(Duration::ZERO))
            .await
            .is_ok()
        {
            return None;
        }
        Some(amount)
    }

    /// Refuses a catch-up's resume of the tracked lock at `out_point` that would broadcast its
    /// Core transaction for a payment Platform may refuse at the protocol version the network
    /// runs. A catch-up runs unasked, with no request naming the addresses the payment credits,
    /// so what it can credit is read from the lock's row and the flow that built it
    /// ([`TrackedLockCredits`]).
    ///
    /// Nothing is asked, and the resume goes on as before, when it would broadcast nothing new:
    /// the payment credits no platform address (an identity's registration, top-up or
    /// invitation), the row needs no send ([`Self::may_send_core_lock`]), or its record already
    /// proves the transaction final, so the resume completes from that proof without a send
    /// (the first step of [`Self::resume_asset_lock`]). Otherwise the network's version is asked
    /// afresh, as for a request ([`dash_sdk::Sdk::network_protocol_version_now`]: one proved
    /// query), and the resume goes on only when Platform at that version takes whatever the
    /// payment can credit.
    ///
    /// A refusal is the consensus error Platform would give, as [`PlatformWalletError::Sdk`],
    /// or the reason the network's version could not be read: the SDK's error, the same way, or
    /// [`PlatformWalletError::NetworkProtocolVersionUnsupported`]. Nothing is written either
    /// way; the catch-up leaves the row as it is for the next catch-up or an explicit resume.
    pub(crate) async fn refuse_uncreditable_catch_up_send(
        &self,
        out_point: &OutPoint,
    ) -> Result<(), PlatformWalletError> {
        let Some(TrackedResumeMetadata { funding_type, .. }) =
            self.tracked_resume_metadata(out_point).await
        else {
            // Not tracked: the resume reports it.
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
        // One local record check, never a wait: the probe the resume itself starts with.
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

/// The platform addresses the payment a tracked asset lock funds can credit, as far as its row
/// ([`TrackedAssetLock`](crate::wallet::asset_lock::tracked::TrackedAssetLock)) and the flow that
/// built it say. The row records the funding type and, for a shielded funding, its Orchard
/// recipient, which is no platform address; it records no platform address the payment credits.
enum TrackedLockCredits {
    /// None: an identity's registration, top-up or invitation funds an identity.
    NoAddress,
    /// An address of one of these types (one address of each): a platform-address funding's
    /// recipients, read as P2PKH addresses.
    ///
    /// The flow funds a P2PKH or a P2PQKH recipient and the row does not say which. A lock
    /// for a P2PQKH recipient is built only on a network a verified answer showed at protocol
    /// version 16 or later (the request is refused below it,
    /// [`AssetLockManager::refuse_uncreditable_addresses_before_funding`]), and a network's
    /// version does not go back, so a catch-up meets such a row only where a P2PKH address is
    /// refused as well. Reading every row as crediting a P2PKH address therefore sends
    /// exactly the locks that credit one while their network still takes it, and leaves a
    /// lock that credits a P2PQKH address for an explicit resume, which names its recipients
    /// and checks those. Recording the recipients on the row would let catch-up send it too.
    OfTheseTypes(Vec<PlatformAddress>),
    /// An address of any type: a shielded funding's surplus output, which neither the row
    /// records nor its flow restricts. Every type must exist and be accepted, which no
    /// protocol version this build knows satisfies (before 16 the post-quantum types do not
    /// exist, from 16 the ECDSA types are refused), so catch-up never sends such a lock: it
    /// waits for an explicit resume, which names its surplus and checks that one. Recording the
    /// surplus on the row would let catch-up check it instead.
    AnyType,
}

impl TrackedLockCredits {
    /// What a payment funded by a lock of `funding_type` can credit.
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

    /// What Platform at `platform_version` answers the payment, whichever of these it credits:
    /// each address type it may credit must exist at that version and dpp's rule must accept
    /// it ([`credited_addresses_at`]). For a lock that may credit any type, that is every type
    /// this build has ([`PlatformAddress::one_of_each_type`]), as the row does not say which
    /// one, if any, its surplus is: a row written by older software may name a type its
    /// network did not have yet.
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

/// The tables of the protocol version a verified answer, obtained now by `network_version_now`,
/// shows the network runs: without such an answer the SDK's error, as
/// [`PlatformWalletError::Sdk`], and for a version this build has no tables for, at which no
/// rule can be asked, [`PlatformWalletError::NetworkProtocolVersionUnsupported`].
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

/// The decision of [`AssetLockManager::refuse_uncreditable_addresses_before_funding`], before
/// its refusal is classed: `credited` asked of dpp's rule at `sdk_version`, and, when
/// `sends_core_lock` and the network's version can decide the answer, both facts asked at the
/// version `network_version_now` reads from a verified answer obtained for this request.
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

/// Whether the protocol version the network runs can decide if Platform takes a transition
/// crediting `credited`, whatever version the SDK is at, below the network's or above it: one
/// of them is of a type that exists only from a version above the lowest this build knows
/// ([`PlatformAddress::initial_protocol_version`]), or dpp's rule
/// ([`validate_credited_address_types`]) refuses one of them at some version this build knows.
/// Both are asked of dpp, so a type it adds or a rule it changes needs no change here.
fn validity_depends_on_network_version(credited: &[&PlatformAddress]) -> bool {
    let lowest_known = PlatformVersion::first().protocol_version;
    credited.iter().any(|address| {
        address.initial_protocol_version() > lowest_known
            || PLATFORM_VERSIONS.iter().any(|platform_version| {
                !validate_credited_address_types([*address], platform_version).is_valid()
            })
    })
}

/// What Platform at `platform_version` answers a transition of `transition_type` crediting
/// `credited`: [`StateTransitionNotActiveError`] when one of them is of a type that version
/// does not have yet ([`PlatformAddress::initial_protocol_version`]; a node cannot decode the
/// transition before it), naming the latest such first version, and otherwise what dpp's
/// [`validate_credited_address_types`] decides.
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

/// `result` as a refusal: its consensus error, as the SDK's structure check reports one.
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

/// `error` as the end of a payment whose lock is `resumable` (`Some` only for
/// a lock that is tracked and has no evidence of a Platform spend, see
/// [`AssetLockStatus::is_resumable`](crate::wallet::asset_lock::tracked::AssetLockStatus::is_resumable)). The one place a funded payment's
/// [`PaymentDelivery::LockHeld`] is decided.
///
/// A lock is named as held only where resuming it can finish this payment:
/// the lock is resumable, and the error proves nothing reached Platform for
/// it. That is a `NotSent` refusal (named through
/// [`PlatformWalletError::PaymentAlreadyDispatched`], keeping its diagnostic
/// and FFI code), or a held-lock error that names this same lock (a finality
/// timeout, a contested input, a recipient mismatch). Every other error keeps
/// its own class and names no lock: a `MaybeSent` one (an unconfirmed or
/// failed Platform submission, a failed write of the lock's status, a
/// Core broadcast whose outcome is unknown) may have spent the lock or may
/// still, and the errors that say this lock is not the way on (consumed,
/// untracked, tracked for another destination, over the input cap,
/// unconfirmable) are refusals of the resume itself. A host finds such a lock
/// in the tracked asset-lock list, not in the error.
///
/// With no resumable lock, an error that names one is demoted to
/// `MaybeSent` ([`PlatformWalletError::without_held_lock`]).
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

/// The errors whose own class is the answer even while the lock is tracked:
/// resuming it is not the way on (see [`hold_resumable_lock`]).
fn refuses_resume(error: &PlatformWalletError) -> bool {
    use PlatformWalletError as E;
    // Read through the payment-class wrappers, and name every variant: a new
    // variant must decide here whether it refuses a resume of the lock.
    match error.dispatched_source() {
        E::AssetLockNotTracked(..)
        | E::AssetLockAlreadyConsumed(..)
        | E::AssetLockFundingMismatch { .. }
        | E::AssetLockInputConflict { .. }
        | E::AssetLockTooManyInputs { .. }
        // No resume pays a lock that records no recipient until one is
        // assigned, nor one Platform may already have used, nor a row the
        // build removed before sending.
        | E::AssetLockRecipientUnknown(..)
        | E::AssetLockConsumptionUnknown(..)
        | E::AssetLockAbandonedBeforeSend { .. } => true,
        E::DocumentEraseBusy
        | E::WalletCreation(..)
        | E::PersisterLoad(..)
        | E::PersisterStore(..)
        | E::PersisterFlush(..)
        | E::PersisterRestore(..)
        | E::WalletNotFound(..)
        | E::AccountNotFound(..)
        | E::WalletRemovedBeforeSend(..)
        | E::WalletRemovedBeforeKeysStored(..)
        | E::IdentityKeysNeedNewerSdkVersion { .. }
        | E::IdentityFundingBelowMinimum { .. }
        | E::PreparedPaymentAddressTaken(..)
        | E::WalletAlreadyExists(..)
        | E::IdentityAlreadyExists(..)
        | E::IdentityNotFound(..)
        | E::NoUsableSigningKey { .. }
        | E::IdentityBalanceUnavailable(..)
        | E::NoPrimaryIdentity
        | E::InvalidIdentityData(..)
        | E::InvitationNetworkMismatch { .. }
        | E::InvitationClaimedByThisWallet { .. }
        | E::InvitationAlreadyClaimed { .. }
        | E::InvitationKeysAlreadyRegistered { .. }
        | E::InvitationNotReady(..)
        | E::Persistence(..)
        | E::ContactRequestNotFound(..)
        | E::IdentityIndexNotSet(..)
        | E::IdentityDiscoveryIncomplete { .. }
        | E::DashpayReceivingAccountAlreadyExists { .. }
        | E::DashpayExternalAccountAlreadyExists { .. }
        | E::DashpayAccountBuild { .. }
        | E::AssetLockTransaction(..)
        | E::TransactionBroadcast(..)
        | E::TransactionBroadcastUnconfirmed(..)
        | E::StaleReservation
        | E::TransactionBuild(..)
        | E::InputMidBroadcast { .. }
        | E::MessageSigningAddressInvalid { .. }
        | E::MessageSigningMessageInvalid { .. }
        | E::MessageSigningKeyUnavailable { .. }
        | E::MessageSigningFailed { .. }
        | E::CoreInsufficientFunds { .. }
        | E::CorePooledInsufficientFunds { .. }
        | E::CoreFundsAwaitingFinality { .. }
        | E::NoSpendableInputs { .. }
        | E::AssetLockProofWait(..)
        | E::AssetLockInputContested { .. }
        | E::AssetLockInsufficientFunds { .. }
        | E::AssetLockFeeAboveCeiling { .. }
        | E::AssetLockFundsAwaitingFinality { .. }
        | E::AssetLockRecipientMismatch { .. }
        | E::AssetLockIdentityRecipientMismatch { .. }
        | E::AssetLockIdentityNotLoaded { .. }
        | E::PaymentAlreadyDispatched { .. }
        | E::RefusedBeforeDispatch { .. }
        | E::Sdk(..)
        | E::IdentityLookupFailed { .. }
        | E::PrivateContactRequestNeedsPrivateReply(..)
        | E::PrivateContactRequestPending(..)
        | E::PublicContactRequestUnconfirmed(..)
        | E::PrivateContactStoreNotRead(..)
        | E::PrivateContactPaymentsNotRestored
        | E::PrivateContactRecoveryUnsupported
        | E::DpnsNameNotFound { .. }
        | E::DecisionProposalNotFound { .. }
        | E::ContractNotFound { .. }
        | E::DocumentNotFound { .. }
        | E::DocumentNotForSale { .. }
        | E::DocumentPriceChanged { .. }
        | E::InsufficientIdentityCredits { .. }
        | E::ContestedNameNotTradable { .. }
        | E::AddressNonceMismatch { .. }
        | E::AddressSync(..)
        | E::AddressOperation(..)
        | E::BalanceHistoryInconsistentHeights { .. }
        | E::InvalidParameter(..)
        | E::MasternodeListUnavailable
        | E::OnlyOutputAddressesFunded { .. }
        | E::OnlyDustInputs { .. }
        | E::ChangeBelowMinimumOutput { .. }
        | E::InputSumOverflow
        | E::AddressNotFound(..)
        | E::KeyDerivation(..)
        | E::WalletLocked
        | E::SeedMismatch { .. }
        | E::SeedBindingUnanswered { .. }
        | E::ContactSyncUnreachable { .. }
        | E::SpvAlreadyRunning
        | E::NoWalletsConfigured
        | E::SpvError(..)
        | E::QuorumNotVerified { .. }
        | E::SpvProcessRestartRequired(..)
        | E::TokenError(..)
        | E::TokenOperationFailed { .. }
        | E::FinalityTimeout(..)
        | E::AssetLockExpired(..)
        | E::AssetLockNotChainLocked { .. }
        | E::ShieldedNoUnspentNotes
        | E::ShieldedInsufficientBalance { .. }
        | E::ShieldedPlanChanged { .. }
        | E::ShieldedSpendTooManyNotes { .. }
        | E::ShieldedWithdrawalAmountOutOfRange { .. }
        | E::WithdrawalAmountOutOfRange { .. }
        | E::NetworkProtocolVersionUnsupported { .. }
        | E::PlatformShieldCapacityExceeded { .. }
        | E::ShieldedBuildError(..)
        | E::ShieldedBroadcastFailed(..)
        | E::ShieldedBroadcastMaybeDelivered(..)
        | E::ShieldedBroadcastUnconfirmed { .. }
        | E::ShieldedIdentityCreateInputsConsumed { .. }
        | E::ShieldedIdentityDebitPending { .. }
        | E::ShieldedTipPending
        | E::ShieldedBalanceBusy
        | E::PlatformAddressStateBusy
        | E::ShieldedTipRecipientMismatch { .. }
        | E::ShieldedRecoveryCorrupted { .. }
        | E::ShieldedRecoveryKeysRequired { .. }
        | E::ShieldedSpendUnconfirmed { .. }
        | E::ShieldedSpendNotExecuted { .. }
        | E::MasternodeWithdrawalUnconfirmed { .. }
        | E::ShieldedSyncFailed(..)
        | E::ShutdownIncomplete(..)
        | E::ShieldedTreeUpdateFailed(..)
        | E::ShieldedStoreError(..)
        | E::ShieldedMerkleWitnessUnavailable(..)
        | E::ShieldedNoRecordedAnchor(..)
        | E::ShieldedKeyDerivation(..)
        | E::ShieldedNotBound
        | E::ShieldedTooManyNotes { .. }
        | E::ShieldedProtocolVersionMismatch { .. }
        | E::TokenShieldedPoolDisabled { .. }
        | E::TokenConfigurationUnavailable { .. }
        | E::TokenMintToPoolNotPermitted { .. }
        | E::TokenShieldedInsufficientBalance { .. }
        | E::TokenShieldedPoolSpendPending { .. }
        | E::ShieldedOperationInProgress
        | E::MasternodeVotingKeyNotInWallet { .. } => false,
    }
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    /// Run `phase`, the part of an asset-lock-funded operation that follows
    /// the moment its Core lock exists (broadcast by this call, or resumed)
    /// and ends when Platform accepts the funded transition, and class its
    /// error as [`Self::funded_lock_error`] does.
    ///
    /// The one seam every funded flow routes that phase through: identity
    /// registration and top-up, platform-address and shielded funding, the
    /// invitation voucher, the IS→CL fallback, and the build pipeline's own
    /// steps after its broadcast.
    pub(crate) async fn with_funded_lock<T, Fut>(
        &self,
        out_point: Option<OutPoint>,
        phase: Fut,
    ) -> Result<T, PlatformWalletError>
    where
        Fut: Future<Output = Result<T, PlatformWalletError>>,
    {
        match phase.await {
            Ok(value) => Ok(value),
            Err(error) => Err(self.funded_lock_error(error, out_point).await),
        }
    }

    /// The class of an error that ended an asset-lock-funded operation after
    /// its lock at `out_point` was broadcast or resumed: never `NotSent`.
    /// A refusal that proves nothing reached Platform names the lock as held
    /// while it is resumable (see [`hold_resumable_lock`]); otherwise
    /// (a `MaybeSent` error, or the lock consumed, consumption-unknown, gone,
    /// or no outpoint known) the error is `MaybeSent` and names no lock.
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

    /// The error of a call that built or resumed the lock at `out_point` but
    /// could not hand its result back (the proof did not encode, the
    /// derivation path held an interior NUL), classed as
    /// [`Self::funded_lock_error`] classes it: `MaybeSent`, naming no lock (the
    /// host finds it in the tracked asset-lock list).
    pub async fn handoff_failure(&self, out_point: OutPoint) -> PlatformWalletError {
        self.funded_lock_error(handoff_failure_source(), Some(out_point))
            .await
    }

    /// The resume's form of [`Self::funded_lock_error`]: a lock the failed
    /// resume leaves resumable is named as held for a refusal that proves
    /// nothing reached Platform, and every other error keeps its class (a
    /// resume refused at its entry, the lock not tracked for one, dispatched
    /// nothing), never naming a lock that is not resumable.
    pub(crate) async fn resume_error(
        &self,
        error: PlatformWalletError,
        out_point: &OutPoint,
    ) -> PlatformWalletError {
        let resumable = self.resumable_lock(out_point).await;
        hold_resumable_lock(error, resumable)
    }

    /// `out_point` when it is a lock a resume can still take on: tracked, and
    /// [`AssetLockStatus::is_resumable`](crate::wallet::asset_lock::tracked::AssetLockStatus::is_resumable).
    async fn resumable_lock(&self, out_point: &OutPoint) -> Option<OutPoint> {
        match self.tracked_resume_metadata(out_point).await {
            Some(row) if row.status.is_resumable() => Some(*out_point),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Resolver on AssetLockManager
// ---------------------------------------------------------------------------

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    /// Normalize the final result of an asset-lock-funded Platform submit.
    ///
    /// A matching `already consumed` consensus response is not authenticated,
    /// so it cannot prove that the requested operation completed. Promote the
    /// lock to an SPV-backed ChainLock proof, durably retain it as
    /// consumption-unknown, and preserve the typed host signal. Successful and
    /// unrelated results pass through unchanged.
    ///
    /// `chain_lock_timeout` bounds the IS→CL promotion. `None` does **not**
    /// mean "wait forever" here: it selects
    /// [`RECONCILIATION_CHAIN_LOCK_TIMEOUT`]. Reconciliation always
    /// terminates, because the promotion is a best-effort attempt to attach
    /// evidence to an operation that has *already* finished, and every
    /// production caller reaches it under an FFI `block_on` that would
    /// otherwise pin the host thread for as long as the ChainLock is
    /// missing (offline / unconnected SPV: forever).
    ///
    /// Failing to obtain the proof therefore degrades rather than
    /// propagates: the lock keeps its current status and the typed
    /// [`PlatformWalletError::AssetLockAlreadyConsumed`] is still returned,
    /// so the host's code-24 branch is reached either way and the caller
    /// may retry to pick the proof up later.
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
                    // Bounded, so this arm is reachable in normal operation
                    // (an IS-locked lock consumed seconds after broadcast has
                    // no ChainLock yet). Record nothing, keep the code-24
                    // signal, let the caller retry.
                    //
                    // Deliberately a catch-all, not `FinalityTimeout`-only.
                    // The code-24 classification above came from Platform's
                    // outpoint-matched consensus error, not from this local
                    // lookup, so a `WalletNotFound` / `AssetLockProofWait`
                    // (lock untracked after a restore, persister failure)
                    // does not invalidate it — the
                    // promotion is best-effort evidence-attachment either
                    // way. Propagating those errors instead would swap the
                    // host's actionable already-consumed branch for a
                    // generic local error in exactly the degraded-state
                    // scenarios where that branch is the only path that can
                    // still resolve the operation from Platform-side
                    // evidence. Failures on the RECORDING path below do
                    // propagate (`mark_asset_lock_consumption_unknown` keeps
                    // its `?`).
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
            // Platform answered that this lock is consumed: a failure to
            // record that leaves the old row live, but the lock is never the
            // way on, whatever the failure's own class.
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

    /// Submit `proof` through `submit` with the IS → ChainLock fallback every
    /// funding flow shares, returning the submit's result and the proof it
    /// carried.
    ///
    /// Each submission is wrapped in [`submit_with_cl_height_retry`]. When the
    /// first one fails with an unusable InstantSend proof
    /// ([`needs_chain_lock_proof`]: a stale islock, a transition too large
    /// with it, or a funding transaction over the input cap), the ChainLock
    /// proof for the same outpoint is built and attached to the tracked row
    /// ([`upgrade_to_persisted_chain_lock_proof`](Self::upgrade_to_persisted_chain_lock_proof)),
    /// waiting up to `cl_wait` (`None`: without a bound), and submitted
    /// instead. If the submit that ends the call fails, a ChainLock proof
    /// Platform places the transaction outside of comes off the row
    /// ([`invalidate_rejected_chain_proof`](Self::invalidate_rejected_chain_proof)).
    ///
    /// Once any submission in this call may have reached a node (it failed
    /// with an error the SDK does not class as never sent: the InstantSend
    /// attempt the fallback replaces, or a ChainLock attempt Platform refused
    /// for its height), no later failure proves the lock unspent: a final
    /// refusal the SDK classes as never sent (a signer key missing for the
    /// re-signed transition) is reported as the unconfirmed outcome of that
    /// earlier attempt, so the funded-lock seam names no held lock.
    ///
    /// `flow` names the operation in the log.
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
                Err(e) if needs_chain_lock_proof(&e, &proof) => {
                    tracing::warn!(
                        "IS-lock proof unusable for {} (tx {}): {}; retrying with ChainLock proof",
                        flow,
                        out_point.txid,
                        e
                    );
                    // The InstantSend attempt may have reached a node: from
                    // here no failure proves the lock unspent, so none names
                    // it as held.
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

    /// Rebuild a ChainLock proof for a lock whose IS-lock never propagated,
    /// **persist it**, and hand back the proof with the derivation path the
    /// caller needs to sign.
    ///
    /// The persist is the point. Without it the row stays `Broadcast` with no
    /// proof, and the next resume of the same lock re-enters the proof wait
    /// that timed out in the first place: with `cl_wait = None` that wait can
    /// run its full bound and the operation end in
    /// `TransactionBroadcastUnconfirmed` instead of using the proof this call
    /// already established.
    ///
    /// The upgrade and the row update are the IS→CL fallback's own
    /// ([`upgrade_to_persisted_chain_lock_proof`](Self::upgrade_to_persisted_chain_lock_proof));
    /// this adds the resume that recovers the credit-output path.
    ///
    /// Every funding flow's IS-timeout fallback goes through this.
    pub(crate) async fn resolve_chain_proof_after_is_timeout(
        &self,
        out_point: &OutPoint,
        cl_wait: Option<Duration>,
    ) -> Result<(dpp::prelude::AssetLockProof, DerivationPath), PlatformWalletError> {
        // The lock timed out after its broadcast (or resume): every failure
        // from here on leaves it held, never `NotSent`.
        self.with_funded_lock(Some(*out_point), async {
            let chain_proof = self
                .upgrade_to_persisted_chain_lock_proof(out_point, cl_wait)
                .await?;

            // The row now carries the proof, so this resume takes the
            // already-final arm rather than waiting for one.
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
    ) -> Result<(dpp::prelude::AssetLockProof, DerivationPath), PlatformWalletError> {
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
    ///
    /// `on_built` receives the outpoint of a newly built lock; see
    /// [`AssetLockBuiltObserver`].
    pub(crate) async fn resolve_funding_with_is_timeout_fallback<AS>(
        &self,
        funding: AssetLockFunding,
        funding_type: AssetLockFundingType,
        destination_index: u32,
        recipient: Option<AssetLockRecipient>,
        asset_lock_signer: &AS,
        on_built: Option<&AssetLockBuiltObserver<'_>>,
    ) -> Result<FundingResolution, PlatformWalletError>
    where
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        self.resolve_funding_observing_out_point(
            funding,
            funding_type,
            destination_index,
            recipient,
            asset_lock_signer,
            on_built,
            |_| {},
        )
        .await
    }

    /// Resolve funding, reporting its outpoint once a new lock is admitted for
    /// dispatch or an existing lock passes its role checks, before either the
    /// network-acceptance wait or the proof wait.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn resolve_funding_observing_out_point<AS>(
        &self,
        funding: AssetLockFunding,
        funding_type: AssetLockFundingType,
        destination_index: u32,
        recipient: Option<AssetLockRecipient>,
        asset_lock_signer: &AS,
        on_built: Option<&AssetLockBuiltObserver<'_>>,
        on_out_point: impl FnOnce(OutPoint) + Send,
    ) -> Result<FundingResolution, PlatformWalletError>
    where
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        self.resolve_funding_with_authority(
            funding,
            funding_type,
            destination_index,
            recipient,
            ExistingLockAuthority::RoleMatch,
            asset_lock_signer,
            on_built,
            on_out_point,
        )
        .await
    }

    /// [`Self::resolve_funding_observing_out_point`] with an explicit
    /// [`ExistingLockAuthority`] for the `FromExistingAssetLock` arm. The
    /// other variants build a fresh lock of `funding_type` and ignore it.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn resolve_funding_with_authority<AS>(
        &self,
        funding: AssetLockFunding,
        funding_type: AssetLockFundingType,
        destination_index: u32,
        recipient: Option<AssetLockRecipient>,
        authority: ExistingLockAuthority,
        asset_lock_signer: &AS,
        on_built: Option<&AssetLockBuiltObserver<'_>>,
        on_out_point: impl FnOnce(OutPoint) + Send,
    ) -> Result<FundingResolution, PlatformWalletError>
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
                    // The exact outpoint that timed out comes from the error
                    // payload, read through the class wrapper — no
                    // `find_tracked_unproven_lock` walk needed (which would
                    // pick BTreeMap-first on multiple unproven locks for the
                    // same key).
                    Err(e) => match e.instant_lock_timeout() {
                        Some(out_point) => Ok(FundingResolution::IsTimeout { out_point }),
                        None => Err(e),
                    },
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
                // Same pipeline as `FromWalletBalance`, with drain amount
                // semantics and the caller-picked funding account family.
                match self
                    .create_funded_asset_lock_proof_with_funding_observed(
                        AssetLockBuildAmount::DrainAll { minimum_lock_duffs },
                        account,
                        funding_type,
                        destination_index,
                        recipient,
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
                    built_here_for_no_wallet_drain,
                    ..
                } = self
                    .tracked_resume_metadata(&out_point)
                    .await
                    .ok_or(PlatformWalletError::AssetLockNotTracked(out_point))?;
                if status.is_consumed() {
                    return Err(PlatformWalletError::AssetLockAlreadyConsumed(out_point));
                }
                // Invitation vouchers are bearer instruments: the credit
                // output's private key was exported into a shared link, so
                // consuming the lock through a generic resume/top-up would
                // both misdirect the funds into a local identity and kill
                // the invitee's claim. Refuse unless the caller carries the
                // reclaim flow's explicit authorization.
                let invitation_reclaim = authorized_invitation_reclaim(
                    actual_funding_type,
                    funding_type,
                    consume_invitation_voucher,
                );
                let requested_identity = match recipient {
                    Some(AssetLockRecipient::Identity(identity)) => Some(identity),
                    _ => None,
                };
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
                        requested_identity,
                        actual_funding_type,
                        actual_identity_index,
                        recorded_identity,
                    )
                    // A row no resume takes on (recovered from the chain,
                    // Platform may already have used it) is not held for
                    // this payment: the refusal names no lock to resume.
                    .map_err(|error| {
                        if status.is_resumable() {
                            error
                        } else {
                            error.without_held_lock()
                        }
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
                        requested_identity,
                        current.funding_type,
                        current.identity_index,
                        current.identity_recipient,
                    )
                };
                on_out_point(out_point);
                // 300s is a window for the record or a mined-height lookup to
                // prove the lock, not a finality timeout: on expiry the caller
                // falls back to an unbounded ChainLock wait, so a resumed
                // broadcast lock never fails just because IS was slow.
                match self
                    .resume_authorized_asset_lock(
                        &out_point,
                        Some(Duration::from_secs(300)),
                        &authorize,
                    )
                    .await
                {
                    Ok((proof, path)) => Ok(FundingResolution::Resolved(ResolvedFunding {
                        proof,
                        path,
                        tracked_out_point: Some(out_point),
                    })),
                    // Read through the class wrapper: the resume names no
                    // lock for a row it cannot take on (a proofless
                    // `RecoveredFromChain` one), but its timeout still
                    // routes to the ChainLock fallback.
                    Err(e) => match e.instant_lock_timeout() {
                        // Outpoint from the error (which equals `out_point`
                        // from the variant in practice — but we use the error
                        // payload for parity with the FromWalletBalance arm).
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
) -> Result<(), PlatformWalletError> {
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

/// The single cross-role pair [`ExistingLockAuthority::ShieldedRemainderToAddresses`]
/// unlocks: a shielded-funding lock consumed as an address top-up.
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

/// The two dedicated invitation-reclaim destinations. Explicit authority is
/// still mandatory; generic registration/top-up recovery always passes false.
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
/// identity index. An unbound top-up may serve a top-up, but only of the
/// identity its row recorded (`recorded_identity`): another identity is
/// [`PlatformWalletError::AssetLockIdentityRecipientMismatch`], and a lock that
/// records none (rebuilt from the chain, its credit output naming no identity)
/// is [`PlatformWalletError::AssetLockRecipientUnknown`] until a recipient is
/// assigned. Invitation vouchers never pass this generic validator—the
/// explicit reclaim authorization above is the only bypass.
#[allow(clippy::too_many_arguments)]
fn validate_existing_asset_lock_role(
    out_point: OutPoint,
    expected_funding_type: AssetLockFundingType,
    expected_identity_index: u32,
    requested_identity: Option<Identifier>,
    actual_funding_type: AssetLockFundingType,
    actual_identity_index: u32,
    recorded_identity: Option<Identifier>,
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

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use key_wallet::bip32::ChildIndex;

    /// A refusal of the lock's resume keeps refusing it inside a
    /// payment-class wrapper, and an unrelated error does not.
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

    /// One address of every type this build has.
    fn every_address_type() -> [PlatformAddress; 4] {
        [
            PlatformAddress::P2pkh([1; 20]),
            PlatformAddress::P2sh([2; 20]),
            PlatformAddress::P2pqkh([3; 32]),
            PlatformAddress::P2pqsh([4; 32]),
        ]
    }

    /// The network's version can decide a request crediting an address of any type this build
    /// has, whatever the SDK's version: a P2PKH or P2SH address is refused from protocol
    /// version 16, and a post-quantum one exists only from 16. No address type is judged alike
    /// by every version this build knows, so only a request crediting no address needs no
    /// answer.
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

    /// The decision under test, for a fresh lock, at an SDK at `sdk_version`, reading the
    /// network's version from `network`, and whether it was asked.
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

    /// [`decide_at`] an SDK still at protocol version 14, as an unpinned SDK is before its
    /// first proved read.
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

    /// An SDK pinned at the latest protocol version admits a post-quantum address by its own
    /// version, while the network it faces can still run 15, where a node cannot decode a
    /// transition naming one. The network is asked all the same: an answer showing 15 refuses
    /// the request with the consensus error Platform gives, and one showing 16 admits it.
    #[tokio::test]
    async fn should_ask_the_network_for_a_post_quantum_address_from_an_sdk_pinned_above_it() {
        let latest = PlatformVersion::latest();
        for address in [
            PlatformAddress::P2pqkh([3; 32]),
            PlatformAddress::P2pqsh([4; 32]),
        ] {
            let from = address.initial_protocol_version();
            assert!(latest.protocol_version >= from, "{address}");

            let (refused, asked) = decide_at(latest, &[&address], Ok(from - 1)).await;

            assert!(asked, "{address}: the network is asked");
            let refused = refused.expect_err("the network does not have the type yet");
            match consensus_refusal(&refused) {
                ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(error)) => {
                    assert_eq!(error.current_protocol_version(), from - 1);
                    assert_eq!(error.required_protocol_version(), from);
                }
                other => panic!("{address}: expected the not-active refusal, got {other:?}"),
            }
            let (admitted, asked) = decide_at(latest, &[&address], Ok(from)).await;
            assert!(asked, "{address}: the network is asked");
            admitted.unwrap_or_else(|error| panic!("{address}: {error:?}"));
        }
    }

    /// The consensus error `refusal` carries.
    fn consensus_refusal(refusal: &PlatformWalletError) -> &ConsensusError {
        match refusal.dispatched_source() {
            PlatformWalletError::Sdk(source) => source
                .consensus_error()
                .unwrap_or_else(|| panic!("expected a consensus refusal, got {refusal:?}")),
            other => panic!("expected the SDK's consensus refusal, got {other:?}"),
        }
    }

    /// A probe hold still covering protocol version 15 answers `network_proven_below(16)` from
    /// the hold, though the epoch it proved can have ended and the network moved to 16. The
    /// request's version is read from an answer obtained for it instead: one showing 16
    /// refuses a P2PKH recipient before any lock is built, and one showing 15 admits it. The
    /// mock SDK cannot hold one version and answer a fresh query with another, so the decision
    /// is driven directly with the hold's SDK on one side and the fresh answer on the other.
    #[tokio::test]
    async fn should_refuse_by_a_fresh_answer_showing_16_while_a_probe_hold_covers_15() {
        let sdk = cold_mock_sdk_on_network_at(15);
        assert!(
            sdk.network_proven_below(16).await.expect("a mock answers"),
            "the hold shows the network below 16"
        );
        let p2pkh = PlatformAddress::P2pkh([1; 20]);

        let (refused, asked) = decide_at_14(&[&p2pkh], Ok(16)).await;

        assert!(asked, "the network is asked for this request");
        let refused = refused.expect_err("the fresh answer shows 16");
        assert!(
            matches!(
                consensus_refusal(&refused),
                ConsensusError::BasicError(BasicError::DeprecatedPlatformAddressTypeError(error))
                    if error.address() == &p2pkh
            ),
            "{refused:?}"
        );
        let (admitted, _) = decide_at_14(&[&p2pkh], Ok(15)).await;
        admitted.expect("a fresh answer showing 15 admits it");
    }

    /// A post-quantum address exists from protocol version 16: on a network at 15 a node cannot
    /// decode a transition naming one, so it is refused with the consensus error Platform gives,
    /// naming the transition, the network's version and the first version that has the type.
    /// At 16 it is admitted.
    #[tokio::test]
    async fn should_refuse_a_post_quantum_address_until_the_network_has_its_type() {
        for address in [
            PlatformAddress::P2pqkh([3; 32]),
            PlatformAddress::P2pqsh([4; 32]),
        ] {
            let from = address.initial_protocol_version();

            let (refused, asked) = decide_at_14(&[&address], Ok(from - 1)).await;

            assert!(asked, "{address}");
            let refused = refused.expect_err("the type does not exist yet");
            match consensus_refusal(&refused) {
                ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(error)) => {
                    assert_eq!(error.state_transition_type(), "ShieldFromAssetLock");
                    assert_eq!(error.current_protocol_version(), from - 1);
                    assert_eq!(error.required_protocol_version(), from);
                }
                other => panic!("{address}: expected the not-active refusal, got {other:?}"),
            }
            let (admitted, _) = decide_at_14(&[&address], Ok(from)).await;
            admitted.unwrap_or_else(|error| panic!("{address}: {error:?}"));
        }
    }

    /// A query for the network's version that fails refuses the request with the SDK's own
    /// error, kept typed, and a version this build has no tables for refuses it too; before a
    /// fresh lock both are `NotSent`.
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

        let failed = fresh.refused_before_funding(failed.expect_err("no verified answer"));
        assert_eq!(failed.payment_delivery(), PaymentDelivery::NotSent);
        assert!(
            matches!(
                failed.dispatched_source(),
                PlatformWalletError::Sdk(dash_sdk::Error::Generic(reason))
                    if reason == "connection refused"
            ),
            "{failed:?}"
        );

        let latest = PlatformVersion::latest().protocol_version;
        let (unknown, _) = decide_at_14(&[&p2pkh], Ok(latest + 1)).await;
        let unknown = fresh.refused_before_funding(unknown.expect_err("no tables"));
        assert_eq!(unknown.payment_delivery(), PaymentDelivery::NotSent);
        assert!(matches!(
            unknown.dispatched_source(),
            PlatformWalletError::NetworkProtocolVersionUnsupported { network, .. }
                if *network == latest + 1
        ));
    }

    /// The network is not asked when the request puts no Core lock on it, when the SDK's own
    /// version already refuses it, or when it credits no address, whatever the SDK's version.
    /// Every request crediting an address that may put a Core lock on the network is asked
    /// about (see the tests above); the rule is asked at the SDK's version either way.
    #[tokio::test]
    async fn should_ask_the_network_only_when_a_core_lock_may_be_sent_for_a_request_crediting_an_address(
    ) {
        let p2pkh = PlatformAddress::P2pkh([1; 20]);
        let p2pqkh = PlatformAddress::P2pqkh([3; 32]);
        let at_latest = PlatformVersion::latest();
        let at_14 = PlatformVersion::get(14).expect("protocol version 14");
        let cases: [(&[&PlatformAddress], &PlatformVersion, bool, bool); 6] = [
            // Nothing new reaches the network: the SDK's version decides.
            (&[&p2pkh], at_14, false, false),
            (&[&p2pqkh], at_latest, false, false),
            (&[&p2pkh], at_latest, false, true),
            // The SDK's own version refuses it before anything is asked.
            (&[&p2pkh], at_latest, true, true),
            // No address for any version to refuse.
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
            let context = format!(
                "{credited:?} at {} sending {sends_core_lock}",
                sdk_version.protocol_version
            );
            assert!(!asked.get(), "{context}: no round trip");
            assert_eq!(result.is_err(), expect_refused, "{context}: {result:?}");
        }
    }

    /// Every refusal before a fresh lock is built is `NotSent`, whatever its own class; one of a
    /// resume is never `NotSent`, whatever its own class, as an earlier attempt may have sent
    /// the lock.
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
        let not_sent = || PlatformWalletError::NetworkProtocolVersionUnsupported {
            network: 99,
            latest_supported: 16,
        };
        let maybe_sent = || PlatformWalletError::Sdk(dash_sdk::Error::Generic("down".into()));

        for refusal in [not_sent(), maybe_sent()] {
            let rendered = format!("{refusal:?}");
            assert_eq!(
                fresh.refused_before_funding(refusal).payment_delivery(),
                PaymentDelivery::NotSent,
                "{rendered}"
            );
        }
        for refusal in [not_sent(), maybe_sent()] {
            let rendered = format!("{refusal:?}");
            let refused = resume.refused_before_funding(refusal);
            assert_eq!(
                refused.payment_delivery(),
                PaymentDelivery::MaybeSent,
                "{rendered}"
            );
            assert_eq!(refused.held_asset_lock(), None, "{rendered}");
            assert_eq!(format!("{:?}", refused.dispatched_source()), rendered);
        }
    }

    #[test]
    fn should_resume_a_top_up_fallback_only_to_the_recorded_identity() {
        use crate::wallet::asset_lock::tracked::AssetLockStatus;
        let out_point = OutPoint::null();
        let identity = Identifier::from([7u8; 32]);
        let other = Identifier::from([8u8; 32]);
        let row = |funding_type, status, identity_recipient| TrackedResumeMetadata {
            funding_type,
            identity_index: 0,
            status,
            identity_recipient,
            shielded_recipient: None,
            built_here_for_no_wallet_drain: false,
        };
        let unbound = AssetLockFundingType::IdentityTopUpNotBound;

        assert!(authorize_top_up_resume(
            out_point,
            identity,
            &row(unbound, AssetLockStatus::ChainLocked, Some(identity))
        )
        .is_ok());
        assert!(matches!(
            authorize_top_up_resume(
                out_point,
                identity,
                &row(unbound, AssetLockStatus::ChainLocked, None)
            ),
            Err(PlatformWalletError::AssetLockRecipientUnknown(_))
        ));
        assert!(matches!(
            authorize_top_up_resume(
                out_point,
                identity,
                &row(unbound, AssetLockStatus::ChainLocked, Some(other))
            ),
            Err(PlatformWalletError::AssetLockIdentityRecipientMismatch { .. })
        ));
        assert!(matches!(
            authorize_top_up_resume(
                out_point,
                identity,
                &row(unbound, AssetLockStatus::Consumed, Some(identity))
            ),
            Err(PlatformWalletError::AssetLockAlreadyConsumed(_))
        ));
        assert!(authorize_top_up_resume(
            out_point,
            identity,
            &row(
                AssetLockFundingType::IdentityTopUp,
                AssetLockStatus::ChainLocked,
                None
            )
        )
        .is_ok());
    }

    #[test]
    fn existing_lock_role_validation_binds_identity_funding() {
        let out_point = OutPoint::null();
        let validate = |expected, expected_index, actual, actual_index| {
            validate_existing_asset_lock_role(
                out_point,
                expected,
                expected_index,
                None,
                actual,
                actual_index,
                None,
            )
        };

        assert!(validate(
            AssetLockFundingType::IdentityRegistration,
            7,
            AssetLockFundingType::IdentityRegistration,
            7,
        )
        .is_ok());
        for error in [
            validate(
                AssetLockFundingType::IdentityRegistration,
                7,
                AssetLockFundingType::IdentityRegistration,
                8,
            ),
            validate(
                AssetLockFundingType::IdentityRegistration,
                7,
                AssetLockFundingType::IdentityTopUp,
                7,
            ),
            validate(
                AssetLockFundingType::IdentityRegistration,
                0,
                AssetLockFundingType::IdentityInvitation,
                0,
            ),
        ] {
            assert!(matches!(
                error,
                Err(PlatformWalletError::AssetLockFundingMismatch { .. })
            ));
        }

        assert!(validate(
            AssetLockFundingType::IdentityTopUp,
            11,
            AssetLockFundingType::IdentityTopUp,
            11,
        )
        .is_ok());
        assert!(matches!(
            validate(
                AssetLockFundingType::IdentityTopUp,
                11,
                AssetLockFundingType::IdentityTopUp,
                12,
            ),
            Err(PlatformWalletError::AssetLockFundingMismatch { .. })
        ));
    }

    const ALL_FUNDING_TYPES: [AssetLockFundingType; 6] = [
        AssetLockFundingType::IdentityRegistration,
        AssetLockFundingType::IdentityTopUp,
        AssetLockFundingType::IdentityTopUpNotBound,
        AssetLockFundingType::IdentityInvitation,
        AssetLockFundingType::AssetLockAddressTopUp,
        AssetLockFundingType::AssetLockShieldedAddressTopUp,
    ];

    #[test]
    fn should_admit_only_a_shielded_lock_as_address_funding_under_the_shielded_remainder_authority()
    {
        for expected in ALL_FUNDING_TYPES {
            for actual in ALL_FUNDING_TYPES {
                let the_pair = expected == AssetLockFundingType::AssetLockAddressTopUp
                    && actual == AssetLockFundingType::AssetLockShieldedAddressTopUp;
                assert_eq!(
                    authorized_shielded_remainder_to_addresses(
                        actual,
                        expected,
                        ExistingLockAuthority::ShieldedRemainderToAddresses,
                    ),
                    the_pair,
                    "{expected:?} <- {actual:?} under the shielded-remainder authority"
                );
                assert!(
                    !authorized_shielded_remainder_to_addresses(
                        actual,
                        expected,
                        ExistingLockAuthority::RoleMatch,
                    ),
                    "{expected:?} <- {actual:?} must stay with the role check under RoleMatch"
                );
            }
        }
    }

    /// A shielded lock's remainder funds addresses only while its row shows
    /// this wallet built it for no wallet drain. A row swept and rebuilt from
    /// the chain keeps the role but has no recorded recipient, and a drain's
    /// lock carries its operation id: both are refused, on the row read
    /// first and on the row a resume claims alike.
    #[test]
    fn should_admit_a_shielded_remainder_only_on_a_row_built_here_for_no_wallet_drain() {
        use crate::changeset::ShieldedRecipientRaw;
        use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};

        let lock = |shielded_recipient: Option<ShieldedRecipientRaw>, operation_id| {
            TrackedResumeMetadata::of(&TrackedAssetLock {
                operation_id,
                shielded_recipient,
                identity_recipient: None,
                platform_address_recipients: None,
                out_point: OutPoint::null(),
                transaction: dashcore::Transaction {
                    version: 3,
                    lock_time: 0,
                    input: vec![],
                    output: vec![],
                    special_transaction_payload: None,
                },
                account_index: 0,
                funding_type: AssetLockFundingType::AssetLockShieldedAddressTopUp,
                identity_index: 0,
                amount: 100_000,
                status: AssetLockStatus::Broadcast,
                proof: None,
            })
        };
        let admits = |row: &TrackedResumeMetadata| {
            admits_shielded_remainder(
                row.funding_type,
                row.built_here_for_no_wallet_drain,
                AssetLockFundingType::AssetLockAddressTopUp,
                ExistingLockAuthority::ShieldedRemainderToAddresses,
            )
        };

        let recipient = Some([0x33; 43]);
        assert!(admits(&lock(recipient, None)), "built here, for no drain");
        assert!(
            !admits(&lock(None, None)),
            "rebuilt from the chain: the role stays, the provenance is gone"
        );
        assert!(
            !admits(&lock(recipient, Some([0x44; 16]))),
            "a wallet drain's lock is settled only by the drain"
        );
        assert!(
            !admits_shielded_remainder(
                AssetLockFundingType::AssetLockShieldedAddressTopUp,
                true,
                AssetLockFundingType::AssetLockAddressTopUp,
                ExistingLockAuthority::RoleMatch,
            ),
            "never without the authority"
        );
    }

    #[test]
    fn should_resume_an_unbound_top_up_lock_only_to_the_identity_it_recorded() {
        let out_point = OutPoint::null();
        let recorded = Identifier::from([0x21; 32]);
        let other = Identifier::from([0x22; 32]);
        let validate = |expected, requested, recorded| {
            validate_existing_asset_lock_role(
                out_point,
                expected,
                11,
                requested,
                AssetLockFundingType::IdentityTopUpNotBound,
                999,
                recorded,
            )
        };

        // The recorded identity, through the managed or the unbound route.
        for expected in [
            AssetLockFundingType::IdentityTopUp,
            AssetLockFundingType::IdentityTopUpNotBound,
        ] {
            assert!(validate(expected, Some(recorded), Some(recorded)).is_ok());
        }
        // Any other identity, the holder's own included, is refused.
        assert!(matches!(
            validate(AssetLockFundingType::IdentityTopUp, Some(other), Some(recorded)),
            Err(PlatformWalletError::AssetLockIdentityRecipientMismatch {
                out_point: o,
                recorded: r,
                requested: q,
            }) if o == out_point && r == recorded && q == other
        ));
        // A lock that records no identity pays nobody until one is assigned.
        for requested in [Some(other), None] {
            assert!(matches!(
                validate(AssetLockFundingType::IdentityTopUp, requested, None),
                Err(PlatformWalletError::AssetLockRecipientUnknown(o)) if o == out_point
            ));
        }
        // An operation that names no identity cannot pay the recorded one.
        assert!(matches!(
            validate(
                AssetLockFundingType::IdentityTopUpNotBound,
                None,
                Some(recorded)
            ),
            Err(PlatformWalletError::AssetLockFundingMismatch { .. })
        ));
        // Not a top-up operation at all.
        assert!(matches!(
            validate(
                AssetLockFundingType::IdentityRegistration,
                Some(recorded),
                Some(recorded)
            ),
            Err(PlatformWalletError::AssetLockFundingMismatch { .. })
        ));
    }

    #[test]
    fn explicit_invitation_reclaim_allows_registration_and_topup_only() {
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

    // -----------------------------------------------------------------
    // Reconciliation promotion-failure regressions
    //
    // Two tests pin the two failure shapes of the IS→CL promotion inside
    // `reconcile_asset_lock_submit_result`, one per arm of the deliberate
    // catch-all on its `Err` branch:
    //   - `already_consumed_reconciliation_terminates_without_a_chainlock`
    //     pins the BOUNDED-WAIT shape (`FinalityTimeout`);
    //   - `already_consumed_reconciliation_downgrades_non_timeout_promotion_failure`
    //     pins the DEGRADED-LOCAL-STATE shape (`AssetLockProofWait`, from a
    //     failing record lookup).
    // Each first asserts the promotion error variant DIRECTLY, so the two
    // scenarios cannot silently collapse onto the same path, then asserts
    // the shared downgrade outcome.
    // -----------------------------------------------------------------

    use crate::changeset::{
        ClientStartState, PersistenceCapabilities, PersistenceError, PersistenceErrorKind,
        PlatformWalletChangeSet, PlatformWalletPersistence,
    };
    use crate::test_support::{
        cold_mock_sdk_on_network_at, funded_wallet_manager, pinned_mock_sdk_on_network_at,
        AlwaysRejectedBroadcaster, DurabilityTestPersister, FlushAnswer, NoopTestPersister,
    };
    use crate::wallet::asset_lock::manager::AssetLockManager;
    use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
    use crate::wallet::persister::WalletPersister;
    use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
    use dpp::consensus::basic::identity::IdentityAssetLockTransactionOutPointAlreadyConsumedError;
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::ConsensusError;
    use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
    use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
    use key_wallet::account::account_type::StandardAccountType;
    use key_wallet::managed_account::transaction_record::TransactionRecord;
    use std::cell::Cell;
    use std::sync::Arc;
    use tokio::sync::Notify;

    /// A manager on `sdk` over a funded wallet that tracks one proofless lock, of the
    /// platform-address funding type, at `status`.
    struct TrackedLockContext {
        manager: AssetLockManager<AlwaysRejectedBroadcaster>,
        wallet_manager:
            Arc<tokio::sync::RwLock<key_wallet_manager::WalletManager<PlatformWalletInfo>>>,
        wallet_id: WalletId,
        out_point: OutPoint,
    }

    impl TrackedLockContext {
        async fn new(sdk: dash_sdk::Sdk, status: AssetLockStatus) -> Self {
            let (wallet_manager, wallet_id, generation, _signer) =
                funded_wallet_manager(StandardAccountType::BIP44Account).await;
            let manager = AssetLockManager::new(
                Arc::new(sdk),
                Arc::clone(&wallet_manager),
                wallet_id,
                Arc::new(Notify::new()),
                Arc::new(AlwaysRejectedBroadcaster),
                WalletPersister::new(wallet_id, Arc::new(NoopTestPersister)),
                generation,
            );
            let transaction = dashcore::Transaction {
                version: 3,
                lock_time: 0,
                input: vec![],
                output: vec![],
                special_transaction_payload: None,
            };
            let out_point = OutPoint::new(transaction.txid(), 0);
            wallet_manager
                .write()
                .await
                .get_wallet_info_mut(&wallet_id)
                .expect("wallet registered")
                .tracked_asset_locks
                .insert(
                    out_point,
                    TrackedAssetLock {
                        operation_id: None,
                        shielded_recipient: None,
                        identity_recipient: None,
                        platform_address_recipients: None,
                        out_point,
                        transaction,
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
                out_point,
            }
        }

        async fn status(&self) -> AssetLockStatus {
            self.wallet_manager
                .read()
                .await
                .get_wallet_info(&self.wallet_id)
                .and_then(|info| info.tracked_asset_locks.get(&self.out_point))
                .map(|lock| lock.status.clone())
                .expect("the lock stays tracked")
        }
    }

    /// A resume relays a lock's Core transaction with no finality proof from a `Built` or a
    /// `Broadcast` row whose record does not already prove the transaction final, whether or not
    /// an earlier attempt sent it, so then its recorded amount is given; a lock holding a proof,
    /// consumed or recovered gives none, and neither does a `Built` or `Broadcast` row whose
    /// record holds the InstantSend lock.
    #[tokio::test]
    async fn should_give_the_amount_of_a_lock_only_while_a_resume_would_relay_it_unproven() {
        use key_wallet::account::AccountType;
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
        use key_wallet::managed_account::transaction_record::TransactionDirection;
        use key_wallet::transaction_checking::{TransactionContext, TransactionType};

        for (status, expected) in [
            (AssetLockStatus::Built, Some(1_000_000)),
            (AssetLockStatus::Broadcast, Some(1_000_000)),
            (AssetLockStatus::InstantSendLocked, None),
            (AssetLockStatus::ChainLocked, None),
            (AssetLockStatus::RecoveredFromChain, None),
            (AssetLockStatus::Consumed, None),
        ] {
            let ctx = TrackedLockContext::new(
                dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"),
                status.clone(),
            )
            .await;
            assert_eq!(
                ctx.manager
                    .amount_of_a_lock_a_resume_would_send(&ctx.out_point)
                    .await,
                expected,
                "{status:?}"
            );
        }

        for status in [AssetLockStatus::Built, AssetLockStatus::Broadcast] {
            let ctx = instant_reconciliation_context().await;
            {
                let record = TransactionRecord::new(
                    ctx.transaction.clone(),
                    AccountType::Standard {
                        index: ChildIndex::ZERO,
                        standard_account_type: StandardAccountType::BIP44Account,
                    },
                    TransactionContext::InstantSend(dashcore::InstantLock::default()),
                    TransactionType::Standard,
                    TransactionDirection::Outgoing,
                    Vec::new(),
                    Vec::new(),
                    0,
                );
                let mut wm = ctx.wallet_manager.write().await;
                let info = wm
                    .get_wallet_info_mut(&ctx.wallet_id)
                    .expect("wallet must remain registered");
                info.core_wallet
                    .accounts
                    .standard_bip44_accounts
                    .get_mut(&ChildIndex::ZERO)
                    .expect("funded fixture has BIP44 account 0")
                    .transactions_mut()
                    .insert(ctx.out_point.txid, record);
                let lock = info
                    .tracked_asset_locks
                    .get_mut(&ctx.out_point)
                    .expect("the lock is tracked");
                lock.status = status.clone();
                lock.proof = None;
            }
            assert_eq!(
                ctx.manager
                    .amount_of_a_lock_a_resume_would_send(&ctx.out_point)
                    .await,
                None,
                "{status:?}: the record proves the lock final, so the resume sends nothing"
            );
        }
    }

    /// A resume may put its Core lock on the network only while its row still needs a send
    /// (`Built`, `Broadcast`, whose resume broadcasts the Core transaction): then the network
    /// is asked, and on one at protocol version 16 a P2PKH recipient is refused, never as
    /// `NotSent` and naming no lock, with the row left as it was; on one at 15 it is admitted.
    /// A resume of a lock with a proof, or of a consumed one, sends no Core transaction and is
    /// left to the steps after (an SDK still at 14 admits the address by its own version).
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
                let ctx =
                    TrackedLockContext::new(cold_mock_sdk_on_network_at(network), status.clone())
                        .await;
                let resume = AssetLockFunding::FromExistingAssetLock {
                    out_point: ctx.out_point,
                    consume_invitation_voucher: false,
                };
                let context = format!("{status:?} on a network at {network}");

                let result = ctx
                    .manager
                    .refuse_uncreditable_addresses_before_funding(
                        &resume,
                        StateTransitionType::AddressFundingFromAssetLock,
                        [&p2pkh],
                    )
                    .await;

                if may_send && network == 16 {
                    let refused = result.expect_err(&context);
                    assert!(
                        matches!(
                            consensus_refusal(&refused),
                            ConsensusError::BasicError(
                                BasicError::DeprecatedPlatformAddressTypeError(error)
                            ) if error.address() == &p2pkh
                        ),
                        "{context}: {refused:?}"
                    );
                    assert_eq!(
                        refused.payment_delivery(),
                        PaymentDelivery::MaybeSent,
                        "{context}"
                    );
                    assert_eq!(refused.held_asset_lock(), None, "{context}");
                } else {
                    result.unwrap_or_else(|error| panic!("{context}: {error:?}"));
                }
                assert_eq!(
                    ctx.status().await,
                    status,
                    "{context}: the row is as it was"
                );
            }
        }
    }

    /// An SDK pinned at the latest protocol version admits a post-quantum address by its own
    /// version. Before a fresh lock it asks the network all the same: on one a verified answer
    /// shows at 15 the request is refused, `NotSent`, with the consensus error Platform gives;
    /// on one at 16 it is admitted.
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
            let ctx = TrackedLockContext::new(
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
                let refused = result.expect_err("the network does not have the type yet");
                assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
                assert!(
                    matches!(
                        consensus_refusal(&refused),
                        ConsensusError::BasicError(
                            BasicError::StateTransitionNotActiveError(error)
                        ) if error.current_protocol_version() == 15
                    ),
                    "{refused:?}"
                );
            } else {
                result.unwrap_or_else(|error| panic!("on {network}: {error:?}"));
            }
        }
    }

    /// Shared fixture: a funded wallet with ONE tracked, IS-locked asset
    /// lock whose effective proof is an Instant proof — the shape that
    /// routes `reconcile_asset_lock_submit_result` through the
    /// `upgrade_to_chain_lock_proof` promotion (a Chain proof would
    /// short-circuit past it).
    ///
    /// The built funding transaction is deliberately NOT registered as a
    /// `TransactionRecord` anywhere: `build_asset_lock_transaction` only
    /// reserves inputs, nothing is broadcast, and `NoopTestPersister`
    /// keeps the persistence trait's `Ok(None)` record lookup. Out of the
    /// box the promotion therefore fast-fails with `AssetLockProofWait`
    /// ("transaction not found"); a test that wants the bounded-wait
    /// `FinalityTimeout` shape instead must register a (non-chain-locked)
    /// record for `transaction` first.
    struct InstantReconciliationContext {
        manager: AssetLockManager<AlwaysRejectedBroadcaster>,
        wallet_manager:
            Arc<tokio::sync::RwLock<key_wallet_manager::WalletManager<PlatformWalletInfo>>>,
        wallet_id: WalletId,
        transaction: dashcore::Transaction,
        out_point: OutPoint,
        instant_proof: AssetLockProof,
        signer: crate::test_support::WalletSigner,
    }

    async fn instant_reconciliation_context() -> InstantReconciliationContext {
        instant_reconciliation_context_with(Arc::new(NoopTestPersister)).await
    }

    /// A persister whose transaction-record lookup fails, as a backend error
    /// would.
    struct FailingLookupPersister;

    impl PlatformWalletPersistence for FailingLookupPersister {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }

        fn get_core_tx_record(
            &self,
            _wallet_id: WalletId,
            _txid: &dashcore::Txid,
        ) -> Result<Option<TransactionRecord>, PersistenceError> {
            Err(PersistenceError::LockPoisoned)
        }
    }

    async fn instant_reconciliation_context_with(
        persistence: Arc<dyn PlatformWalletPersistence>,
    ) -> InstantReconciliationContext {
        use dashcore::{InstantLock, Network};
        use key_wallet::account::account_type::StandardAccountType;
        use tokio::sync::Notify;

        let (wallet_manager, wallet_id, generation, signer) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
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
            WalletPersister::new(wallet_id, persistence),
            Arc::clone(&generation),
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

        // An INSTANT proof: this is what selects the `upgrade_to_chain_lock_proof`
        // arm. A Chain proof would short-circuit and never exercise the wait.
        let instant_proof = AssetLockProof::Instant(InstantAssetLockProof::new(
            InstantLock::default(),
            transaction.clone(),
            0,
        ));
        {
            let mut wm = wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet_id)
                .expect("wallet must remain registered")
                .tracked_asset_locks
                .insert(
                    out_point,
                    TrackedAssetLock {
                        platform_address_recipients: None,
                        operation_id: None,
                        shielded_recipient: None,
                        identity_recipient: None,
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
        }

        InstantReconciliationContext {
            manager,
            wallet_manager,
            wallet_id,
            transaction,
            out_point,
            instant_proof,
            signer,
        }
    }

    /// Re-track the fixture's lock as an unbound top-up recording
    /// `recorded` (or nothing).
    async fn track_as_unbound_top_up(
        ctx: &InstantReconciliationContext,
        recorded: Option<Identifier>,
    ) {
        let mut wm = ctx.wallet_manager.write().await;
        let lock = wm
            .get_wallet_info_mut(&ctx.wallet_id)
            .expect("wallet must remain registered")
            .tracked_asset_locks
            .get_mut(&ctx.out_point)
            .expect("fixture lock is tracked");
        lock.funding_type = AssetLockFundingType::IdentityTopUpNotBound;
        lock.identity_recipient = recorded;
    }

    /// The managed top-up's resume of an existing unbound lock goes through
    /// the recorded recipient: another identity and a lock that records none
    /// are refused before any proof is awaited, and the lock stays tracked
    /// and unconsumed for the right resume.
    #[tokio::test]
    async fn should_refuse_to_resume_an_unbound_top_up_lock_to_another_identity() {
        let ctx = instant_reconciliation_context().await;
        let recorded = Identifier::from([0x31; 32]);
        let holder = Identifier::from([0x32; 32]);
        let resolve = |identity| {
            ctx.manager.resolve_funding_with_is_timeout_fallback(
                AssetLockFunding::FromExistingAssetLock {
                    out_point: ctx.out_point,
                    consume_invitation_voucher: false,
                },
                AssetLockFundingType::IdentityTopUp,
                0,
                Some(AssetLockRecipient::Identity(identity)),
                &ctx.signer,
                None,
            )
        };

        track_as_unbound_top_up(&ctx, Some(recorded)).await;
        assert!(matches!(
            resolve(holder).await,
            Err(PlatformWalletError::AssetLockIdentityRecipientMismatch {
                recorded: r,
                requested: q,
                ..
            }) if r == recorded && q == holder
        ));

        track_as_unbound_top_up(&ctx, None).await;
        assert!(matches!(
            resolve(holder).await,
            Err(PlatformWalletError::AssetLockRecipientUnknown(o)) if o == ctx.out_point
        ));

        let wm = ctx.wallet_manager.read().await;
        let lock = &wm
            .get_wallet_info(&ctx.wallet_id)
            .unwrap()
            .tracked_asset_locks[&ctx.out_point];
        assert_eq!(lock.status, AssetLockStatus::InstantSendLocked);
    }

    /// The fixture's lock on `persister`, with a ChainLock proof of it.
    async fn recoverable_lock_on(
        persister: &Arc<DurabilityTestPersister>,
    ) -> (InstantReconciliationContext, AssetLockProof) {
        let ctx = instant_reconciliation_context_with(
            Arc::clone(persister) as Arc<dyn PlatformWalletPersistence>
        )
        .await;
        let chain_proof = AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: 42,
            out_point: ctx.out_point,
        });
        (ctx, chain_proof)
    }

    async fn tracked_lock(ctx: &InstantReconciliationContext) -> TrackedAssetLock {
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

    /// A flush that succeeds over a buffer another drain emptied wrote no
    /// recovery marker, and none is left to write: memory goes back to the
    /// row the disk still has.
    #[tokio::test]
    async fn should_roll_back_a_recovered_lock_another_flush_dropped() {
        let persister = Arc::new(DurabilityTestPersister::buffered(
            PersistenceCapabilities::ASSET_LOCK_RECONCILIATION,
        ));
        let (ctx, chain_proof) = recoverable_lock_on(&persister).await;
        persister.answer_flushes_with(FlushAnswer::FindsTheBufferDropped);

        let dropped = ctx
            .manager
            .mark_asset_lock_consumption_unknown(&ctx.out_point, chain_proof)
            .await;

        assert!(matches!(dropped, Err(PlatformWalletError::Persistence(_))));
        let lock = tracked_lock(&ctx).await;
        assert_eq!(lock.status, AssetLockStatus::InstantSendLocked);
        assert_eq!(lock.proof, Some(ctx.instant_proof.clone()));
    }

    #[tokio::test]
    async fn should_roll_back_a_recovered_lock_whose_flush_failed_for_good() {
        let persister = Arc::new(DurabilityTestPersister::buffered(
            PersistenceCapabilities::ASSET_LOCK_RECONCILIATION,
        ));
        let (ctx, chain_proof) = recoverable_lock_on(&persister).await;
        persister.answer_flushes_with(FlushAnswer::Fails(PersistenceErrorKind::Fatal));

        let failed = ctx
            .manager
            .mark_asset_lock_consumption_unknown(&ctx.out_point, chain_proof)
            .await;

        assert!(matches!(failed, Err(PlatformWalletError::Persistence(_))));
        assert_eq!(
            tracked_lock(&ctx).await.status,
            AssetLockStatus::InstantSendLocked
        );
    }

    /// A transient failure keeps the marker buffered for a later flush, so
    /// memory keeps it too.
    #[tokio::test]
    async fn should_keep_a_recovered_lock_after_a_transient_flush_failure() {
        let persister = Arc::new(DurabilityTestPersister::buffered(
            PersistenceCapabilities::ASSET_LOCK_RECONCILIATION,
        ));
        let (ctx, chain_proof) = recoverable_lock_on(&persister).await;
        persister.answer_flushes_with(FlushAnswer::Fails(PersistenceErrorKind::Transient));

        let failed = ctx
            .manager
            .mark_asset_lock_consumption_unknown(&ctx.out_point, chain_proof.clone())
            .await;

        assert!(matches!(failed, Err(PlatformWalletError::Persistence(_))));
        let lock = tracked_lock(&ctx).await;
        assert_eq!(lock.status, AssetLockStatus::RecoveredFromChain);
        assert_eq!(lock.proof, Some(chain_proof));
    }

    /// A one-step store refused before staging left nothing for a later
    /// commit to write, even when the refusal is transient: memory goes back
    /// to the row the disk still has.
    #[tokio::test]
    async fn should_roll_back_a_recovered_lock_refused_before_staging() {
        let persister = Arc::new(DurabilityTestPersister::one_step(
            PersistenceCapabilities::ASSET_LOCK_RECONCILIATION,
        ));
        let (ctx, chain_proof) = recoverable_lock_on(&persister).await;
        persister.refuse_before_staging_with(PersistenceErrorKind::Transient);

        let refused = ctx
            .manager
            .mark_asset_lock_consumption_unknown(&ctx.out_point, chain_proof)
            .await;

        assert!(matches!(refused, Err(PlatformWalletError::Persistence(_))));
        let lock = tracked_lock(&ctx).await;
        assert_eq!(lock.status, AssetLockStatus::InstantSendLocked);
        assert_eq!(lock.proof, Some(ctx.instant_proof.clone()));
    }

    /// Where the store is the commit the flush only notifies the host: it
    /// is still made, and its failure is reported without taking the marker
    /// back.
    #[tokio::test]
    async fn should_notify_the_host_and_keep_the_lock_when_the_store_commits_inline() {
        let persister = Arc::new(DurabilityTestPersister::inline(
            PersistenceCapabilities::ASSET_LOCK_RECONCILIATION,
        ));
        let (ctx, chain_proof) = recoverable_lock_on(&persister).await;
        let flushes_before = persister.flush_count();
        persister.answer_flushes_with(FlushAnswer::Fails(PersistenceErrorKind::Fatal));

        let notified = ctx
            .manager
            .mark_asset_lock_consumption_unknown(&ctx.out_point, chain_proof)
            .await;

        assert!(matches!(notified, Err(PlatformWalletError::Persistence(_))));
        assert_eq!(persister.flush_count(), flushes_before + 1);
        assert_eq!(
            tracked_lock(&ctx).await.status,
            AssetLockStatus::RecoveredFromChain
        );
    }

    /// The unauthenticated code-24 consensus response that puts
    /// `reconcile_asset_lock_submit_result` on the reconciliation path.
    fn already_consumed_error(out_point: OutPoint) -> dash_sdk::Error {
        dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
            IdentityAssetLockTransactionOutPointAlreadyConsumedError::new(
                out_point.txid,
                out_point.vout as usize,
            )
            .into(),
        )))
    }

    /// A matching already-consumed report whose consumption-unknown status
    /// cannot be recorded (here the backend lacks the reconciliation
    /// capability, so the row is left as it was) names no lock: Platform
    /// answered that the lock is spent, so it is not the way on, though the
    /// old row still reads as resumable. An unconfirmed submission names
    /// none either: it may still spend the lock. Both stay `MaybeSent`
    /// through the funded-lock seam.
    #[tokio::test]
    async fn should_name_no_lock_after_platform_evidence_of_a_spend() {
        let ctx = instant_reconciliation_context_with(Arc::new(FailingLookupPersister)).await;
        let chain_proof = AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: 42,
            out_point: ctx.out_point,
        });
        let unrecorded = ctx
            .manager
            .reconcile_asset_lock_submit_result::<()>(
                Err(already_consumed_error(ctx.out_point)),
                &ctx.out_point,
                &chain_proof,
                None,
            )
            .await
            .expect_err("the consumption-unknown status cannot be recorded");
        assert!(
            matches!(
                unrecorded.dispatched_source(),
                PlatformWalletError::Persistence(_)
            ),
            "{unrecorded:?}"
        );
        let unconfirmed = ctx
            .manager
            .reconcile_asset_lock_submit_result::<()>(
                Err(dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(
                    dash_sdk::Error::Generic("no proof".into()),
                ))),
                &ctx.out_point,
                &chain_proof,
                None,
            )
            .await
            .expect_err("unconfirmed");

        for error in [unrecorded, unconfirmed] {
            let rendered = format!("{error:?}");
            let seam = ctx
                .manager
                .funded_lock_error(error, Some(ctx.out_point))
                .await;
            assert_eq!(
                seam.payment_delivery(),
                crate::PaymentDelivery::MaybeSent,
                "{rendered}"
            );
            assert_eq!(seam.held_asset_lock(), None, "{rendered}");
        }
    }

    /// The downgrade outcome both promotion-failure shapes must share:
    /// `reconcile_asset_lock_submit_result` (called with `None`, exactly
    /// what every production call site passes) still returns the typed
    /// code-24 `AssetLockAlreadyConsumed`, and the tracked row keeps what
    /// it had — no ChainLock proof was obtainable, so nothing may claim
    /// consumption-unknown state, and a later retry can still pick the
    /// proof up.
    async fn assert_downgraded_to_already_consumed(ctx: &InstantReconciliationContext) {
        let error = ctx
            .manager
            .reconcile_asset_lock_submit_result::<()>(
                Err(already_consumed_error(ctx.out_point)),
                &ctx.out_point,
                &ctx.instant_proof,
                None,
            )
            .await
            .expect_err("an already-consumed report always ends as a typed error");

        assert!(
            matches!(
                error,
                PlatformWalletError::AssetLockAlreadyConsumed(actual) if actual == ctx.out_point
            ),
            "a failed IS→CL promotion must DOWNGRADE to the code-24 signal the hosts \
             branch on — not propagate the promotion's own error, got {error:?}"
        );

        let wm = ctx.wallet_manager.read().await;
        let lock = wm
            .get_wallet_info(&ctx.wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get(&ctx.out_point)
            .expect("lock stays tracked");
        assert_eq!(
            lock.status,
            AssetLockStatus::InstantSendLocked,
            "without a chain proof the lock must NOT be promoted to RecoveredFromChain"
        );
        assert_eq!(
            lock.proof,
            Some(ctx.instant_proof.clone()),
            "the tracked proof must be untouched by a failed promotion"
        );
    }

    /// Regression: the already-consumed reconciliation must TERMINATE when
    /// the ChainLock it wants never arrives.
    ///
    /// Shape: the funding transaction is present and tracked and its record
    /// is registered but not in a chain-locked block, the effective proof
    /// is an InstantSend proof (so the IS→CL promotion runs and dispatches
    /// to `wait_for_chain_lock`), and no SPV chainlock is ever delivered.
    ///
    /// Before the fix a `None` reconciliation timeout meant "wait forever"
    /// and this future never resolved. Under FFI that is a permanently
    /// pinned host thread, since every production call site is reached
    /// through `runtime().block_on(...)`. The realistic trigger is
    /// ordinary: a lock consumed seconds after broadcast is IS-locked but
    /// not yet chain-locked (~2.5 min away), and never chain-locked at all
    /// when the device is offline.
    ///
    /// `start_paused` lets the runtime auto-advance the bounded sleep, so
    /// the assertion is that the call resolves at all — and resolves as the
    /// typed code-24 `AssetLockAlreadyConsumed` the hosts branch on, not as
    /// the `FinalityTimeout` of the failed promotion.
    #[tokio::test(start_paused = true)]
    async fn already_consumed_reconciliation_terminates_without_a_chainlock() {
        use key_wallet::account::account_type::StandardAccountType;
        use key_wallet::account::AccountType;
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
        use key_wallet::managed_account::transaction_record::{
            TransactionDirection, TransactionRecord,
        };
        use key_wallet::transaction_checking::{TransactionContext, TransactionType};

        let ctx = instant_reconciliation_context().await;

        // Register the funding tx's record (mempool context, NOT chain-
        // locked) under BIP44 account 0, so the promotion's record lookup
        // succeeds and the wait reads the record's own context rather than
        // only the mined-height locator.
        {
            let record = TransactionRecord::new(
                ctx.transaction.clone(),
                AccountType::Standard {
                    index: ChildIndex::ZERO,
                    standard_account_type: StandardAccountType::BIP44Account,
                },
                TransactionContext::Mempool,
                TransactionType::Standard,
                TransactionDirection::Outgoing,
                Vec::new(),
                Vec::new(),
                0,
            );
            let mut wm = ctx.wallet_manager.write().await;
            wm.get_wallet_info_mut(&ctx.wallet_id)
                .expect("wallet must remain registered")
                .core_wallet
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .expect("funded fixture has BIP44 account 0")
                .transactions_mut()
                .insert(ctx.out_point.txid, record);
        }

        // Pin the SCENARIO, not just the outcome: the promotion itself must
        // burn the bound and report `FinalityTimeout` (auto-advanced under
        // `start_paused`), proving this test exercises the timeout arm of
        // the reconciliation catch-all and not the fast-fail one.
        let promotion_err = ctx
            .manager
            .upgrade_to_chain_lock_proof(&ctx.out_point, Some(RECONCILIATION_CHAIN_LOCK_TIMEOUT))
            .await
            .expect_err("no ChainLock ever arrives: the promotion must fail");
        assert!(
            matches!(
                promotion_err,
                PlatformWalletError::FinalityTimeout(actual) if actual == ctx.out_point
            ),
            "expected the promotion to time out waiting for a ChainLock, got {promotion_err:?}"
        );

        assert_downgraded_to_already_consumed(&ctx).await;
    }

    /// Companion regression pinning the DELIBERATE breadth of the
    /// promotion's `Err` catch-all in `reconcile_asset_lock_submit_result`
    /// (see the comment on that arm): a NON-timeout promotion failure must
    /// be downgraded to the code-24 signal exactly like a timeout, because
    /// the already-consumed classification came from Platform's
    /// outpoint-matched consensus error — a failed local lookup does not
    /// invalidate it, and the non-timeout failures occur precisely in the
    /// degraded-local-state scenarios where the host's code-24 branch is
    /// the only path that can still resolve the operation.
    ///
    /// Shape: the lock is tracked, its transaction record is not in memory
    /// (the fixture never broadcasts), and the persister's record lookup
    /// fails. The promotion fails at once with `AssetLockProofWait` instead
    /// of waiting. (A lookup that answers `Ok(None)` is not this shape: the
    /// promotion then waits for the ChainLock through the mined-height
    /// locator, and ends in `FinalityTimeout` at the bound.)
    ///
    /// "Fixing" the catch-all to propagate everything but
    /// `FinalityTimeout` turns the reconcile result below into
    /// `AssetLockProofWait` and fails this test — that narrowing was
    /// proposed and declined in review (finding 9237664c50df); this test
    /// keeps the decision from silently regressing.
    #[tokio::test(start_paused = true)]
    async fn already_consumed_reconciliation_downgrades_non_timeout_promotion_failure() {
        let ctx = instant_reconciliation_context_with(Arc::new(FailingLookupPersister)).await;

        // Pin the SCENARIO first: with the record lookup failing, the
        // promotion must fail with the NON-timeout `AssetLockProofWait`
        // fast-fail. If a future fixture change made the record findable,
        // this assertion — not a silently green downgrade check — fails.
        let promotion_err = ctx
            .manager
            .upgrade_to_chain_lock_proof(&ctx.out_point, Some(RECONCILIATION_CHAIN_LOCK_TIMEOUT))
            .await
            .expect_err("record lookup failed: the promotion must fail");
        assert!(
            matches!(promotion_err, PlatformWalletError::AssetLockProofWait(_)),
            "expected the non-timeout AssetLockProofWait fast-fail, got {promotion_err:?}"
        );

        assert_downgraded_to_already_consumed(&ctx).await;
    }
}
