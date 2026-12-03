//! Orchestrated platform-address funding from a Core asset lock.
//!
//! Mirrors `IdentityWallet::register_identity_with_funding` from the
//! identity-side flow but credits Platform addresses with the asset
//! lock's value via an `AddressFundingFromAssetLockTransition` instead
//! of creating an identity.
//!
//! ## Pipeline
//!
//! 1. **Pre-flight** — exactly-one-`None`-recipient invariant; each
//!    address must belong to the supplied platform-payment account.
//! 2. **Resolve funding** — delegate to the shared
//!    [`AssetLockManager::resolve_funding_with_is_timeout_fallback`].
//!    `FromWalletBalance` builds an asset-lock tx out of the
//!    `AssetLockAddressTopUp` BIP44 family and waits for IS/CL;
//!    `FromExistingAssetLock` resumes from a tracked outpoint.
//! 3. **Submit** — `addresses.top_up_with_signers(...)` inside the
//!    shared `submit_with_cl_height_retry` wrapper. IS→CL fallback
//!    fires both on Core-side timeout (resolver returns `IsTimeout`)
//!    and on an unusable IS proof (`needs_chain_lock_proof`: Platform
//!    rejected the IS lock, the IS proof made the transition too
//!    large, or its funding transaction is over the input cap).
//! 4. **Bookkeeping + cleanup** — write each recipient's new credit
//!    balance into `ManagedPlatformAccount` and emit a
//!    `PlatformAddressChangeSet`; then `consume_asset_lock` the
//!    tracked outpoint so the row is marked `Consumed` (terminal)
//!    and dropped from the in-memory tracked-lock map.

use crate::changeset::{AssetLockRecipient, PlatformAddressRecipients};
use crate::wallet::asset_lock::orchestration::{
    out_point_from_proof, AssetLockFunding, FundingResolution, ResolvedFunding,
};
use crate::wallet::asset_lock::AssetLockBuiltObserver;
use crate::wallet::PlatformAddressWallet;
use crate::{PlatformAddressChangeSet, PlatformWalletError};
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::top_up_address::TopUpAddress;
use dash_sdk::query_types::AddressInfos;
use dpp::address_funds::fee_strategy::AddressFundsFeeStrategyStep;
use dpp::address_funds::{AddressFundsFeeStrategy, PlatformAddress};
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::state_transition::address_funding_from_asset_lock_transition::calculate_address_funding_from_asset_lock_min_required_fee;
use dpp::state_transition::address_funding_from_asset_lock_transition::v0::AddressFundingFromAssetLockTransitionV0;
use dpp::state_transition::address_funding_from_asset_lock_transition::AddressFundingFromAssetLockTransition;
use dpp::state_transition::errors::StateTransitionError;
use dpp::state_transition::{StateTransition, StateTransitionStructureValidation};
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::PlatformP2PKHAddress;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

const ADDRESS_FUNDING_FROM_ASSET_LOCK_INPUT_COUNT: usize = 0;

impl PlatformAddressWallet {
    /// Fund platform addresses from a Core L1 asset lock, with the
    /// asset-lock proof signed by an external `key_wallet::signer::Signer`.
    ///
    /// This is the orchestrated entry point: it covers the full
    /// build → broadcast → wait-for-IS-or-CL → submit-with-CL-retry →
    /// IS→CL-fallback → consume pipeline. The host never sees the
    /// asset-lock private key — both Core-side derivation (inside the
    /// asset-lock manager) and ST-side signing
    /// (`StateTransition::sign_with_core_signer`) go through
    /// `asset_lock_signer`, which atomically derives + signs +
    /// zeroises inside its trust boundary.
    ///
    /// # Arguments
    ///
    /// * `funding` — How to source the funding asset lock. `FromWalletBalance`
    ///   builds a fresh asset lock from Core UTXOs; `FromExistingAssetLock`
    ///   resumes from a tracked outpoint (after app relaunch or a stuck
    ///   broadcast).
    /// * `platform_account_index` — Platform payment account whose
    ///   addresses receive credits. Used for both the membership
    ///   pre-flight and the post-success balance write.
    /// * `addresses` — Map from recipient `PlatformAddress` to optional
    ///   amount in credits. Exactly one entry must be `None` — the
    ///   remainder-after-fees-and-explicit-outputs recipient (the lock
    ///   is consumed in full, so a remainder bucket is mandatory).
    /// * `_fee_strategy` — **IGNORED.** Retained so the pre-derivation
    ///   signature still compiles for out-of-tree callers; pass
    ///   whatever you passed before (`vec![]` is fine). The strategy
    ///   actually used is derived from `addresses` by
    ///   [`remainder_fee_strategy`], because the only address that can
    ///   legitimately absorb the fee is the remainder output and its
    ///   consensus index is a property of that map's ordering, not of
    ///   any caller's list order. A binding that computes the index
    ///   from its own list order silently mis-targets the fee whenever
    ///   the remainder is not also first lexicographically, so the
    ///   index is not the caller's to supply. This mirrors the C
    ///   ABI, where `fee_strategy` / `fee_strategy_count` are likewise
    ///   still accepted and ignored.
    ///
    ///   [`PlatformAddressWallet::fund_from_asset_lock_external`] has no
    ///   such compatibility obligation (it is new in this release) and
    ///   therefore omits the argument rather than carrying the vestige
    ///   forward.
    /// * `address_signer` — Signs per-input `AddressWitness` for any
    ///   additional inputs from existing platform addresses (today
    ///   none — combining external inputs with an asset-lock proof is
    ///   not exercised here, but `AddressFundingFromAssetLockTransitionV0`
    ///   does allow it).
    /// * `asset_lock_signer` — Signs the outer state-transition ECDSA
    ///   signature against the asset lock's credit-output key. The
    ///   wallet struct itself carries no key material; signing is
    ///   atomic + zeroising inside this signer.
    /// * `settings` — `PutSettings::user_fee_increase` is threaded
    ///   through to the ST builder. The CL-height retry wrapper bumps
    ///   this value on consensus-10506 to bypass Tenderdash's
    ///   invalid-tx hash cache; the caller's initial value is the
    ///   starting point.
    /// * `on_asset_lock_built` — Receives the outpoint of a newly built
    ///   asset lock before its row is persisted or it is broadcast; see
    ///   [`AssetLockBuiltObserver`]. Not called on resume.
    ///
    /// # Latency budget
    ///
    /// There is intentionally **no ceiling** on this call: a broadcast
    /// asset lock is committed on-chain, and its ChainLock is
    /// deterministic finality that will eventually arrive, so the flow
    /// waits for finality however long it takes rather than reporting a
    /// spurious failure. The components are:
    /// - 300s IS-wait inside the resolver's
    ///   `create_funded_asset_lock_proof` (`AssetLockManager`'s
    ///   InstantSend-preference window before falling back to ChainLock).
    /// - **Unbounded** ChainLock fallback
    ///   (`upgrade_to_chain_lock_proof(None)`) — waits for the ChainLock
    ///   indefinitely (testnet ChainLocks can take ~15min).
    /// - 210s CL-height retry budget (`CL_HEIGHT_RETRY_BUDGET`) per
    ///   `submit_with_cl_height_retry` wrapper.
    /// - Up to two passes through the submit wrapper on the
    ///   IS-rejection path: one for the IS proof, one for the
    ///   upgraded CL proof.
    ///
    /// Happy-path wall time on a healthy testnet is single-digit
    /// seconds (IS-lock typically arrives within 3s of broadcast,
    /// CL-height retry never fires). The unbounded wait only bites when
    /// InstantSend never propagates and the caller must wait out the
    /// slower ChainLock. Callers run this off the main thread and never
    /// cancel it (see the Cancellation note below).
    ///
    /// # Cancellation
    ///
    /// This function is NOT cancellation-safe. The two underlying
    /// retry loops (`submit_with_cl_height_retry` and the
    /// resolver's internal `wait_for_proof`) use
    /// `tokio::time::sleep` / `tokio::sync::Notify` without
    /// structured cancellation hooks. If the caller drops the
    /// returned future:
    /// - Any bumped `user_fee_increase` is lost; the next attempt
    ///   starts from the caller-supplied value, which may hit
    ///   Tenderdash's invalid-tx cache for the bumped variants.
    /// - In-flight submitted state transitions remain in
    ///   Tenderdash's mempool until they commit or expire.
    /// - The tracked asset lock stays at its last-observed status
    ///   (`Broadcast` / `InstantSendLocked` / `ChainLocked`) until
    ///   either `consume_asset_lock` completes or the next resume
    ///   advances it.
    ///
    /// The Swift `AddressFundFromAssetLockController.task` field deliberately
    /// does not call `.cancel()` to avoid these partial-state
    /// outcomes — the FFI call always runs to completion. UI
    /// dismissal hides the progress view without aborting the
    /// work; resume picks the lock back up via
    /// `FromExistingAssetLock`.
    #[allow(clippy::too_many_arguments)]
    pub async fn fund_from_asset_lock<S, AS>(
        &self,
        funding: AssetLockFunding,
        platform_account_index: u32,
        addresses: BTreeMap<PlatformAddress, Option<Credits>>,
        _fee_strategy: AddressFundsFeeStrategy,
        address_signer: &S,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
        on_asset_lock_built: Option<&AssetLockBuiltObserver<'_>>,
    ) -> Result<PlatformAddressChangeSet, PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        self.fund_from_asset_lock_inner(
            funding,
            platform_account_index,
            addresses,
            address_signer,
            asset_lock_signer,
            settings,
            RecipientOwnership::AllOwned,
            false,
            on_asset_lock_built,
        )
        .await
    }

    /// Fund a THIRD PARTY's platform address from a Core L1 asset
    /// lock, with the sender's own address absorbing the remainder
    /// (change) and the fee.
    ///
    /// Sibling to [`PlatformAddressWallet::fund_from_asset_lock`]:
    /// identical pipeline, identical bookkeeping — the ONLY behavioural
    /// delta is the recipient pre-flight. The one signature difference
    /// is that this entry point omits the vestigial `_fee_strategy`
    /// argument: it is new here, so it has no source-compatibility debt
    /// to carry (see that method's `_fee_strategy` note).
    ///
    /// | | `fund_from_asset_lock` | `fund_from_asset_lock_external` |
    /// |---|---|---|
    /// | explicit-amount outputs (`Some(credits)`) | must belong to `platform_account_index` | **any valid P2PKH address** |
    /// | remainder output (`None`) | must belong to `platform_account_index` | must belong to `platform_account_index` |
    /// | address type | P2PKH only | P2PKH only |
    ///
    /// Why this is a separate entry point rather than a relaxation of
    /// the existing one: for every current caller, a typo'd recipient
    /// address is caught today by the membership check. Relaxing that
    /// check in place would silently convert "typo'd address → typed
    /// error before anything is broadcast" into "typo'd address →
    /// asset-lock credits irrecoverably delivered to a stranger". Opting
    /// in by function name keeps that failure mode confined to callers
    /// that actually mean to pay someone else.
    ///
    /// Why the remainder must still be owned: the asset lock is
    /// consumed in full, so the `None` bucket receives everything left
    /// after the explicit outputs and fees — i.e. the change. Sending
    /// change to a stranger is never the intent, and a caller bug that
    /// mixed up which entry was the remainder would leak the entire
    /// lock value rather than the intended payment. Consensus does not
    /// care (it never validates output ownership — see
    /// `test_external_recipient_asset_lock_funding_is_consensus_valid`
    /// in rs-drive-abci), so this is purely a wallet-level safety rail.
    ///
    /// Reconciliation needs no special casing: the third party's output
    /// simply does not resolve to a wallet-owned slot, which
    /// `reconcile_address_infos_with_persistence` already treats as a
    /// normal outcome (it warns and still reports `persisted = true`),
    /// while the sender's remainder output resolves and is credited as
    /// usual.
    ///
    /// # Recovery
    ///
    /// The recipient map is recorded on the tracked lock
    /// ([`TrackedAssetLock::platform_address_recipients`]) and made durable
    /// before the lock is sent, so the caller does not have to associate the
    /// outpoint with its recipients itself, and `on_asset_lock_built` is
    /// informational only. A backend that does not declare
    /// [`EXTERNAL_PLATFORM_ADDRESS_FUNDING`](crate::changeset::PersistenceCapabilities::EXTERNAL_PLATFORM_ADDRESS_FUNDING)
    /// is refused before anything is built. A lock left behind by a failed or
    /// interrupted call is resumed with
    /// [`PlatformAddressWallet::resume_platform_address_funding_to_recorded_recipients`],
    /// or with `AssetLockFunding::FromExistingAssetLock` through this entry
    /// point and the recorded recipients. Any other resume of it — through
    /// [`PlatformAddressWallet::fund_from_asset_lock`], or to other
    /// recipients — is refused before anything is submitted, so the payment
    /// is made or not at all, and is never consumed back into the wallet.
    ///
    /// [`TrackedAssetLock::platform_address_recipients`]: crate::wallet::asset_lock::tracked::TrackedAssetLock::platform_address_recipients
    ///
    /// See [`PlatformAddressWallet::fund_from_asset_lock`] for the
    /// argument-by-argument reference, the latency budget and the
    /// cancellation contract — all of which apply verbatim.
    #[allow(clippy::too_many_arguments)]
    pub async fn fund_from_asset_lock_external<S, AS>(
        &self,
        funding: AssetLockFunding,
        platform_account_index: u32,
        addresses: BTreeMap<PlatformAddress, Option<Credits>>,
        address_signer: &S,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
        on_asset_lock_built: Option<&AssetLockBuiltObserver<'_>>,
    ) -> Result<PlatformAddressChangeSet, PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        self.fund_from_asset_lock_inner(
            funding,
            platform_account_index,
            addresses,
            address_signer,
            asset_lock_signer,
            settings,
            RecipientOwnership::ExternalExplicitOutputs,
            false,
            on_asset_lock_built,
        )
        .await
    }

    /// Resume an interrupted external Platform-address funding to the
    /// recipients its lock recorded. The caller names no recipients, so a
    /// host's recovery cannot redirect someone else's payment, or consume it
    /// into the wallet, and needs no outpoint → recipients association of
    /// its own.
    ///
    /// The remainder (change) recipient is the wallet's own address; the
    /// platform payment account that holds it is the one whose balances the
    /// funding updates, as `platform_account_index` does for
    /// [`Self::fund_from_asset_lock_external`], which this resumes through
    /// with `AssetLockFunding::FromExistingAssetLock`.
    ///
    /// Refused before anything is submitted: a lock that is not tracked
    /// ([`PlatformWalletError::AssetLockNotTracked`]), one of another funding
    /// type ([`PlatformWalletError::AssetLockFundingMismatch`]), a consumed
    /// one ([`PlatformWalletError::AssetLockAlreadyConsumed`]), a
    /// Platform-address lock that records no recipients
    /// ([`PlatformWalletError::InvalidParameter`]: an owned funding, or an
    /// external payment tracked before recipients were recorded, which the
    /// wallet cannot tell apart; the host resumes the latter to the payees it
    /// saved with the payment, and only a lock it knows funds the wallet's own
    /// addresses with [`Self::fund_from_asset_lock`]), and one whose remainder
    /// address no platform payment account of the wallet holds
    /// ([`PlatformWalletError::AddressNotFound`]).
    pub async fn resume_platform_address_funding_to_recorded_recipients<S, AS>(
        &self,
        out_point: dashcore::OutPoint,
        address_signer: &S,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<PlatformAddressChangeSet, PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        let lock = self
            .asset_locks
            .tracked_resume_metadata(&out_point)
            .await
            .ok_or(PlatformWalletError::AssetLockNotTracked(out_point))?;
        if lock.funding_type != AssetLockFundingType::AssetLockAddressTopUp {
            return Err(PlatformWalletError::AssetLockFundingMismatch {
                out_point,
                expected_funding_type: AssetLockFundingType::AssetLockAddressTopUp,
                expected_identity_index: 0,
                actual_funding_type: lock.funding_type,
                actual_identity_index: lock.identity_index,
            });
        }
        if lock.status.is_consumed() {
            return Err(PlatformWalletError::AssetLockAlreadyConsumed(out_point));
        }
        // From here the lock is a tracked, unconsumed Platform-address lock:
        // a refusal before submission names it as held while it is resumable.
        let Some(recipients) = lock.platform_address_recipients else {
            let error = PlatformWalletError::InvalidParameter(format!(
                "asset lock {out_point} records no recipients: resume it to the payees \
                 saved with the payment if it was an external payment tracked before \
                 recipients were recorded, and as an owned funding only if it is known \
                 to fund the wallet's own Platform addresses"
            ));
            return Err(self.pre_submit_funding_error(error, out_point).await);
        };
        let platform_account_index = match self
            .account_holding_remainder(&out_point, &recipients)
            .await
        {
            Ok(index) => index,
            Err(error) => return Err(self.pre_submit_funding_error(error, out_point).await),
        };
        // The row the resume claims must still record these recipients
        // (`recipients_from_row`): one recreated at the outpoint by an owned
        // funding records none and is refused before anything is sent.
        self.fund_from_asset_lock_inner(
            AssetLockFunding::FromExistingAssetLock {
                out_point,
                consume_invitation_voucher: false,
            },
            platform_account_index,
            recipients.as_map().clone(),
            address_signer,
            asset_lock_signer,
            settings,
            RecipientOwnership::ExternalExplicitOutputs,
            true,
            None,
        )
        .await
    }

    /// The index of the platform payment account holding the remainder
    /// address of `recipients`, recorded by the lock at `out_point`.
    async fn account_holding_remainder(
        &self,
        out_point: &dashcore::OutPoint,
        recipients: &PlatformAddressRecipients,
    ) -> Result<u32, PlatformWalletError> {
        let not_held = || {
            PlatformWalletError::AddressNotFound(format!(
                "the remainder address asset lock {out_point} recorded is in no platform \
                 payment account of this wallet"
            ))
        };
        let Some(PlatformAddress::P2pkh(hash)) = recipients.remainder() else {
            return Err(not_held());
        };
        let remainder = PlatformP2PKHAddress::new(*hash);
        let wm = self.wallet_manager.read().await;
        let info = wm.get_wallet_info(&self.wallet_id).ok_or_else(|| {
            PlatformWalletError::WalletNotFound(format!(
                "Wallet {:?} not found in wallet manager",
                hex::encode(self.wallet_id)
            ))
        })?;
        info.core_wallet
            .accounts
            .platform_payment_accounts
            .iter()
            .filter(|(key, _)| key.key_class == 0)
            .find(|(_, account)| account.contains_platform_address(&remainder))
            .map(|(key, _)| key.account)
            .ok_or_else(not_held)
    }

    /// The checks a funding passes before its lock is resolved: the
    /// recipients, the fee strategy and transition they make, the lock
    /// amount's floor, the recipients to record, and for a resume of an
    /// external funding a backend that can advance the lock's row. Returns
    /// the fee strategy, the (floored) funding and the recipients to record.
    async fn preflight_funding(
        &self,
        funding: AssetLockFunding,
        platform_account_index: u32,
        addresses: &BTreeMap<PlatformAddress, Option<Credits>>,
        ownership: RecipientOwnership,
    ) -> Result<
        (
            AddressFundsFeeStrategy,
            AssetLockFunding,
            Option<PlatformAddressRecipients>,
        ),
        PlatformWalletError,
    > {
        // A resumed external payment can succeed on Platform only to have
        // its `Consumed` status dropped by a backend with no asset-lock row
        // writer: after a restart the paid lock would load as pending again.
        // Its row must be one the backend can advance.
        if ownership == RecipientOwnership::ExternalExplicitOutputs
            && matches!(funding, AssetLockFunding::FromExistingAssetLock { .. })
        {
            self.asset_locks.require_tracked_asset_lock_persistence()?;
        }

        // Step 1: pre-flight. Failing fast here avoids broadcasting
        // an unfundable asset-lock tx.
        validate_recipient_addresses(self, platform_account_index, addresses, ownership).await?;

        // Step 1b: derive the fee strategy from the recipient map. This
        // is deliberately NOT a caller-supplied value — see
        // `remainder_fee_strategy` for why a positional index cannot be
        // computed correctly outside this layer.
        let fee_strategy = remainder_fee_strategy(addresses)?;

        // With the fee strategy in hand, check the address-funding
        // transition this map becomes before any lock is resolved: that it
        // is active at the SDK's protocol version, and DPP's own structure
        // validation. The SDK runs the structure check only after the lock
        // is broadcast, and Platform refuses an inactive transition only
        // then; a map refused there would strand Core funds in a lock, one
        // that recorded recipients pin to this map.
        validate_funding_transition(addresses, &fee_strategy, self.sdk.version())?;

        // Step 1c: a fresh L1 asset lock is single-use and
        // non-refundable. Reject or floor it before build/broadcast if
        // it cannot pay the explicit outputs and DPP's static admission
        // fee for this address-funding transition shape — the funds
        // Platform checks the transition for once the lock is on chain.
        let funding = enforce_asset_lock_amount_covers_address_funding_floor(
            funding,
            addresses,
            self.sdk.version(),
        )?;

        // Step 1d: an external funding records its recipients with the lock
        // before the lock is sent, and a resume must name the same ones. The
        // resolver refuses any other resume of such a lock — the owned path
        // included — so a lock built to pay a third party pays it or no one,
        // and is never consumed back into the wallet. An owned funding
        // records nothing.
        let requested = match ownership {
            RecipientOwnership::AllOwned => None,
            RecipientOwnership::ExternalExplicitOutputs => Some(
                PlatformAddressRecipients::new(addresses.clone()).map_err(|error| {
                    PlatformWalletError::AddressOperation(format!(
                        "the recipients cannot be recorded with the asset lock; nothing was \
                         built: {error}"
                    ))
                })?,
            ),
        };
        Ok((fee_strategy, funding, requested))
    }

    /// The class of a resume's refusal before its lock is resolved (the
    /// pre-flight, the recorded recipients, the remainder's account), as
    /// `pre_submit_top_up_error` classes a top-up's. This call dispatched
    /// nothing, but the lock went out before it, so a tracked Platform-address
    /// lock is a funded lock's: named as held while a resume can take it on,
    /// whatever the refusal's own class (a missing persister capability
    /// reads as maybe sent alone), and otherwise (consumed, recovered from
    /// the chain) `MaybeSent`, never a `NotSent` that invites funding another
    /// lock. An outpoint the wallet does not track, or one of another funding
    /// type, is no lock of this payment: the error keeps its own class.
    async fn pre_submit_funding_error(
        &self,
        error: PlatformWalletError,
        out_point: dashcore::OutPoint,
    ) -> PlatformWalletError {
        match self.asset_locks.tracked_resume_metadata(&out_point).await {
            Some(lock) if lock.funding_type == AssetLockFundingType::AssetLockAddressTopUp => {
                self.asset_locks
                    .funded_lock_error(error.before_dispatch(), Some(out_point))
                    .await
            }
            Some(_) | None => error,
        }
    }

    /// Shared body behind [`PlatformAddressWallet::fund_from_asset_lock`]
    /// and [`PlatformAddressWallet::fund_from_asset_lock_external`].
    ///
    /// `ownership` is the single point of divergence between the two
    /// public entry points; everything from Step 2 onward is identical,
    /// because nothing downstream of the pre-flight is
    /// ownership-sensitive (the proof carries every output regardless of
    /// who owns it, and reconciliation resolves whichever subset happens
    /// to be ours).
    ///
    /// There is deliberately no separate `resume_*` variant at this
    /// layer: resuming is expressed as
    /// `AssetLockFunding::FromExistingAssetLock`, a value of the
    /// `funding` parameter, so both public entry points already cover
    /// fresh-build and resume. (The FFI layer does expose distinct
    /// resume symbols, because a C ABI cannot take a Rust enum.)
    #[allow(clippy::too_many_arguments)]
    async fn fund_from_asset_lock_inner<S, AS>(
        &self,
        funding: AssetLockFunding,
        platform_account_index: u32,
        addresses: BTreeMap<PlatformAddress, Option<Credits>>,
        address_signer: &S,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
        ownership: RecipientOwnership,
        recipients_from_row: bool,
        on_asset_lock_built: Option<&AssetLockBuiltObserver<'_>>,
    ) -> Result<PlatformAddressChangeSet, PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        // A refusal before the lock is resolved is classed here, from the
        // funding alone: a new lock sent nothing yet (`before_dispatch`),
        // and an existing lock went out before this call, so a matching
        // tracked one is named as held (`pre_submit_funding_error`).
        let resumed = match &funding {
            AssetLockFunding::FromExistingAssetLock { out_point, .. } => Some(*out_point),
            AssetLockFunding::FromWalletBalance { .. }
            | AssetLockFunding::DrainWalletBalance { .. }
            | AssetLockFunding::DrainAccountBalance { .. } => None,
        };
        let (fee_strategy, funding, requested) = match self
            .preflight_funding(funding, platform_account_index, &addresses, ownership)
            .await
        {
            Ok(checked) => checked,
            Err(error) => {
                return Err(match resumed {
                    Some(out_point) => self.pre_submit_funding_error(error, out_point).await,
                    None => error.before_dispatch(),
                })
            }
        };
        let recipient = requested.clone().map(AssetLockRecipient::PlatformAddresses);
        // The ChainLock fallback checks the row again. A lock this call builds
        // for an external funding records its payees, so its row must still do
        // so there, as one resumed to its recorded recipients must.
        let recipients_must_be_recorded = recipients_from_row
            || (requested.is_some()
                && !matches!(funding, AssetLockFunding::FromExistingAssetLock { .. }));

        // Step 2: resolve funding. `AssetLockAddressTopUp` selects the
        // BIP44 funding family for the Core asset-lock tx. The
        // `destination_index = 0` argument is unused by this funding
        // type (the resolver only consults it for `IdentityTopUp`),
        // so any value is fine.
        //
        // A new lock reports its outpoint before its row is stored or
        // anything is sent, so a failure before the report sent nothing: it
        // is `NotSent` even when its variant alone would read as maybe sent
        // (a missing persister capability, a wallet gone during the build).
        // A resume keeps the resolver's own class.
        let built = AtomicBool::new(false);
        let observe_built = |out_point| {
            built.store(true, Ordering::Relaxed);
            if let Some(on_built) = on_asset_lock_built {
                on_built(out_point);
            }
        };
        let before_build = |error: PlatformWalletError| {
            if resumed.is_none() && !built.load(Ordering::Relaxed) {
                error.before_dispatch()
            } else {
                error
            }
        };
        let ResolvedFunding {
            proof,
            path,
            tracked_out_point,
        } = match if recipients_from_row {
            self.asset_locks
                .resolve_funding_to_recorded_recipients(
                    funding,
                    AssetLockFundingType::AssetLockAddressTopUp,
                    recipient,
                    asset_lock_signer,
                )
                .await?
        } else {
            self.asset_locks
                .resolve_funding_with_is_timeout_fallback(
                    funding,
                    AssetLockFundingType::AssetLockAddressTopUp,
                    /* destination_index */ 0,
                    recipient,
                    asset_lock_signer,
                    Some(&observe_built),
                )
                .await
                .map_err(before_build)?
        } {
            FundingResolution::Resolved(rf) => rf,
            FundingResolution::IsTimeout { out_point } => {
                tracing::warn!(
                    "IS-lock did not propagate within 300s for funded platform-address top-up \
                     (tx {}), falling back to ChainLock proof",
                    out_point.txid
                );
                let (chain_proof, path) = self
                    .asset_locks
                    .resolve_platform_address_chain_proof_after_is_timeout(
                        &out_point,
                        None,
                        requested.as_ref(),
                        recipients_must_be_recorded,
                    )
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
        //
        // The Core lock exists from here on, so every failure until Platform
        // accepts goes through the funded-lock seam: the lock is named as
        // held, never `NotSent`.
        let proof_out_point = out_point_from_proof(&proof);
        // `proof_height` is the broadcast proof's committed block — the
        // height pin for the reconciled absolutes below.
        let (address_infos, proof_height) = self
            .asset_locks
            .with_funded_lock(tracked_out_point, async {
                let (submit_result, effective_proof) = self
                    .asset_locks
                    .submit_with_chain_lock_fallback(
                        proof,
                        settings,
                        None,
                        "platform-address top-up",
                        |proof, s| {
                            addresses.top_up_with_signers(
                                &self.sdk,
                                proof,
                                &path,
                                fee_strategy.clone(),
                                address_signer,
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

        // Step 4: bookkeeping + cleanup. Write the proof-attested
        // balances back into ManagedPlatformAccount, then consume the
        // tracked asset lock (terminal — marks the row `Consumed` and
        // drops it from the in-memory map).

        // Post-condition: every requested recipient must appear in
        // the proof-attested `address_infos` with a `Some(_)` info.
        // A wholly-empty map, an absent recipient, or a
        // `Some(addr) -> None` entry would each be a DAPI /
        // proof-verifier contract violation, NOT a successful
        // zero-credit funding. We fail loud rather than silently
        // consume the asset lock with no recorded credits for some
        // or all recipients.
        //
        // Platform accepted the transition, so this refusal is never
        // `NotSent`.
        validate_address_infos_complete(&addresses, &address_infos)
            .map_err(PlatformWalletError::after_dispatch)?;

        // The shared seam applies the proof-attested balances to the
        // managed accounts, updates the provider's sync seed, and
        // persists — without the persist, rows for these recipients
        // stay frozen at pre-top-up values until the next BLAST sync;
        // on a process restart before that sync,
        // `initialize_from_persisted` would seed
        // `account.address_credit_balance` from the stale rows while
        // the asset-lock record is already `Consumed`, leaving
        // `auto_select_inputs` to under-budget and produce
        // protocol-level rejections until a sync repairs them.
        //
        // The seam persists before returning, and the persist MUST
        // happen before `consume_asset_lock` so we never have a
        // Consumed lock paired with a stale balance row on disk.
        // Persistence errors are logged inside the seam rather than
        // propagated: Platform already accepted the transition, and a
        // persistence hiccup shouldn't mask that.
        //
        // ADDR-09: every recipient of an asset-lock top-up is credited via
        // an on-chain `AddBalanceToAddress` DELTA at exactly this proof's
        // block height. The committed absolutes carry `proof_height` as
        // their height pin (`AddressFunds::as_of_height`), so the sync's
        // apply loops drop that delta (and any older one) instead of
        // re-applying it on top → no `X + X = 2X` double-count, on
        // incremental AND full-scan passes alike.
        //
        // Use the persistence-reporting variant: marking the lock
        // `Consumed` below is irreversible, so it MUST be gated on the
        // reconciled balances actually reaching disk. `persisted` is
        // false ONLY when the in-memory balances were updated but the
        // durable write failed — exactly the case where a Consumed lock
        // would pair with stale rows and under-budget the next spend
        // after a restart.
        let (cs, persisted) = self
            .reconcile_address_infos_with_persistence(
                &address_infos,
                proof_height,
                "fund from asset lock",
            )
            .await;

        if let Some(out_point) = tracked_out_point {
            if !persisted {
                // The proof-attested balances were applied in memory but
                // did not reach disk. Leave the lock non-Consumed: it
                // stays in the Resumable Funding list, and a user Resume
                // gets Platform's deterministic "lock already consumed"
                // rejection — the same benign recovery path as a failed
                // consume below — while the next platform-address sync
                // repairs the stale rows. Consuming here would strand the
                // lock as Consumed over durable balances that under-report
                // the credit.
                tracing::error!(
                    outpoint = %out_point,
                    "skipping consume_asset_lock: the reconciled balance changeset \
                     was not durably stored; the lock stays non-Consumed (Resumable) \
                     rather than pairing a Consumed lock with stale balance rows on disk"
                );
                return Ok(cs);
            }
            // Platform DID accept the top-up — propagating an Err
            // here would misreport the protocol outcome, since the
            // caller's recipient(s) already have credits attested
            // by the proof we just decoded. But: the lock row stays
            // in non-Consumed status, which means it will surface
            // in the Resumable Funding list and the user could try
            // to fund it again — Platform would deterministically
            // reject the duplicate ST with "lock already consumed".
            //
            // The expected failure mode is `WalletNotFound` (the
            // wallet handle vanished between submit-success and
            // this cleanup). Log that as a warn — the user-visible
            // recovery path (Resume + Platform's deterministic
            // rejection) is benign. Anything else is an unexpected
            // invariant violation — log as `error` so it shows up
            // in operational dashboards.
            if let Err(e) = self.asset_locks.consume_asset_lock(&out_point).await {
                match &e {
                    PlatformWalletError::WalletNotFound(_) => {
                        tracing::warn!(
                            outpoint = %out_point,
                            error = %e,
                            "consume_asset_lock: wallet handle vanished after successful Platform submit"
                        );
                    }
                    _ => {
                        tracing::error!(
                            outpoint = %out_point,
                            error = %e,
                            "consume_asset_lock failed unexpectedly after successful Platform submit; \
                             the lock row stays non-Consumed and will surface as Resumable. \
                             A user Resume on it will be rejected by Platform with 'lock already consumed'."
                        );
                    }
                }
            }
        }

        Ok(cs)
    }
}

/// Which recipient outputs must belong to the sender's own managed
/// platform account.
///
/// This is the sole behavioural difference between
/// [`PlatformAddressWallet::fund_from_asset_lock`] and
/// [`PlatformAddressWallet::fund_from_asset_lock_external`]. Consensus
/// itself never validates output ownership, so both modes produce
/// equally valid state transitions — the distinction exists purely to
/// keep an accidental third-party payment from being indistinguishable
/// from a deliberate one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RecipientOwnership {
    /// Every recipient — explicit-amount outputs and the remainder
    /// alike — must be a member of the platform-payment account. This
    /// is the legacy "fund my own addresses" behaviour.
    AllOwned,
    /// Explicit-amount (`Some(credits)`) outputs may be any valid P2PKH
    /// address, including addresses this wallet knows nothing about.
    /// The single remainder (`None`) output must still be owned,
    /// because it is the change.
    ExternalExplicitOutputs,
}

/// Derive the fee strategy for an `AddressFundingFromAssetLock`
/// transition from the recipient map itself.
///
/// ## Why this cannot be a caller-supplied value
///
/// `AddressFundsFeeStrategyStep::ReduceOutput(i)` is POSITIONAL, and
/// consensus resolves `i` against the transition's `outputs`
/// `BTreeMap<PlatformAddress, Option<Credits>>` — i.e. against
/// `PlatformAddress`'s derived `Ord` (P2PKH before P2SH, then the
/// 20-byte hash ascending). See
/// `deduct_fee_from_outputs_or_remaining_balance_of_inputs_v0`, which
/// snapshots `outputs.keys()` before mutating, and
/// `AddressFundingFromAssetLockTransitionActionV0::resolved_outputs`,
/// which preserves those keys verbatim.
///
/// A caller holding a flat array therefore cannot name the fee-paying
/// output without reproducing `PlatformAddress`'s `Ord` exactly. Every
/// binding that tried to do so from array position (the Swift SDK, the
/// JNI `decode_funding_recipients`) got it wrong whenever the remainder
/// was not also first lexicographically — silently charging the fee to
/// an explicit-amount payee instead of the sender's change. With a
/// third-party payee in the set that is a real misallocation, not a
/// wash. Deriving it here, from the same map that becomes the outputs
/// map, is the only place the answer is knowable without duplicating a
/// consensus rule.
///
/// ## Why the remainder is always the right target
///
/// This flow never builds address inputs (`top_up_with_signers` passes
/// `BTreeMap::new()` for them), so `DeductFromInput(_)` has nothing to
/// resolve against and would leave the fee uncovered. Among the
/// outputs, the explicit-amount entries are exact amounts the caller
/// asked to deliver; only the `None` entry is a residual bucket
/// (`total_available - Σ explicit`), so it is the one output that can
/// absorb a fee without shortchanging a payee.
///
/// The `None` entry is unique — [`validate_recipient_shape`] rejects
/// any other cardinality — so the returned strategy is a single step.
fn remainder_fee_strategy(
    addresses: &BTreeMap<PlatformAddress, Option<Credits>>,
) -> Result<AddressFundsFeeStrategy, PlatformWalletError> {
    let index = addresses
        .values()
        .position(|amount| amount.is_none())
        .ok_or_else(|| {
            // Unreachable in the orchestrated flow: `validate_recipient_shape`
            // runs first and requires exactly one `None`. Kept as a typed
            // error rather than an `expect` so a future caller that skips
            // the pre-flight gets a diagnosable failure instead of a panic
            // across the FFI boundary.
            PlatformWalletError::AddressOperation(
                "fund_from_asset_lock requires exactly one remainder (None-amount) recipient to absorb the fee, found none"
                    .to_string(),
            )
        })?;

    // `ReduceOutput` carries a u16. Guard the narrowing so a
    // pathological recipient count cannot wrap the index onto a
    // different — and possibly third-party — output.
    let index: u16 = index.try_into().map_err(|_| {
        PlatformWalletError::AddressOperation(format!(
            "Too many funding recipients: remainder index {} exceeds u16::MAX",
            index
        ))
    })?;

    Ok(vec![AddressFundsFeeStrategyStep::ReduceOutput(index)])
}

/// Checks the address-funding transition that
/// [`TopUpAddress::top_up_with_signers`] will build from `addresses` (no
/// inputs, `fee_strategy` as derived) before the asset lock exists: that it
/// is active at `platform_version`, and DPP's structure validation. The
/// asset-lock proof and witnesses are placeholders: neither rule reads them.
/// The transition generation is the one the submission's conversion
/// (`AddressFundingFromAssetLockTransition::try_from_asset_lock_with_signers`)
/// selects for `platform_version`, and a generation this wallet cannot build
/// is refused here, before the lock, as that conversion would refuse it
/// after. An inactive transition is refused with the
/// `StateTransitionIsNotActiveError` DPP returns for it, and a structure
/// rejection with the same [`dash_sdk::Error`] the SDK's own pre-broadcast
/// check produces.
fn validate_funding_transition(
    addresses: &BTreeMap<PlatformAddress, Option<Credits>>,
    fee_strategy: &AddressFundsFeeStrategy,
    platform_version: &PlatformVersion,
) -> Result<(), PlatformWalletError> {
    let transition = match platform_version
        .dpp
        .state_transition_conversion_versions
        .address_funding_from_asset_lock_transition
    {
        0 => AddressFundingFromAssetLockTransition::V0(AddressFundingFromAssetLockTransitionV0 {
            outputs: addresses.clone(),
            fee_strategy: fee_strategy.clone(),
            ..Default::default()
        }),
        version => {
            return Err(PlatformWalletError::Sdk(dash_sdk::Error::Protocol(
                ProtocolError::UnknownVersionMismatch {
                    method: "validate_funding_transition".to_string(),
                    known_versions: vec![0],
                    received: version,
                },
            )))
        }
    };
    let state_transition = StateTransition::AddressFundingFromAssetLock(transition.clone());
    let active_version_range = state_transition.active_version_range();
    if !active_version_range.contains(&platform_version.protocol_version) {
        return Err(PlatformWalletError::Sdk(dash_sdk::Error::Protocol(
            ProtocolError::StateTransitionError(
                StateTransitionError::StateTransitionIsNotActiveError {
                    state_transition_type: state_transition.name(),
                    active_version_range,
                    current_protocol_version: platform_version.protocol_version,
                },
            ),
        )));
    }
    let result = transition.validate_structure(platform_version);
    if result.is_valid() {
        Ok(())
    } else {
        Err(PlatformWalletError::Sdk(dash_sdk::Error::from(result)))
    }
}

/// Refuses, or floors, a fresh asset lock that cannot fund `addresses`, before
/// it is built or broadcast. Platform checks the funding transition against
/// the lock's value only once the lock is on chain: the value must cover DPP's
/// count-based admission fee, the explicit outputs
/// (`AddressesNotEnoughFunds`, with a penalty charged to the lock), and the
/// fee the remainder output absorbs (`ReduceOutput`). The lock therefore has
/// to hold the explicit outputs plus that admission fee, the fee estimate the
/// transition itself is admitted on; a remainder smaller than it is refused
/// here. A `FromWalletBalance` amount below it is refused; a
/// `DrainAccountBalance`, whose value is known only once it is built, gets it
/// as its floor, which the build enforces on the built lock before it is
/// tracked or broadcast. A resumed lock already exists and is not judged here.
fn enforce_asset_lock_amount_covers_address_funding_floor(
    funding: AssetLockFunding,
    addresses: &BTreeMap<PlatformAddress, Option<Credits>>,
    platform_version: &PlatformVersion,
) -> Result<AssetLockFunding, PlatformWalletError> {
    let required = required_address_funding_asset_lock_duffs(addresses, platform_version);

    match funding {
        AssetLockFunding::FromWalletBalance {
            amount_duffs,
            account_index,
        } => {
            if amount_duffs < required {
                return Err(PlatformWalletError::AssetLockInsufficientFunds {
                    available: amount_duffs,
                    required,
                });
            }
            Ok(AssetLockFunding::FromWalletBalance {
                amount_duffs,
                account_index,
            })
        }
        AssetLockFunding::DrainAccountBalance {
            account,
            minimum_lock_duffs,
        } => Ok(AssetLockFunding::DrainAccountBalance {
            account,
            minimum_lock_duffs: Some(
                minimum_lock_duffs.map_or(required, |floor| floor.max(required)),
            ),
        }),
        AssetLockFunding::DrainWalletBalance { .. } => {
            Err(PlatformWalletError::AssetLockTransaction(
                "pooled wallet drain is available only for shielded funding".into(),
            ))
        }
        funding @ AssetLockFunding::FromExistingAssetLock { .. } => Ok(funding),
    }
}

/// L1 asset-lock value that pays `addresses`' explicit outputs and leaves the
/// remainder DPP's count-based admission fee for the transition, rounded up to
/// whole duffs. A sum past `u64` saturates, so no lock can meet it.
fn required_address_funding_asset_lock_duffs(
    addresses: &BTreeMap<PlatformAddress, Option<Credits>>,
    platform_version: &PlatformVersion,
) -> u64 {
    let explicit_outputs: Credits = addresses
        .values()
        .flatten()
        .fold(0, |sum: Credits, amount| sum.saturating_add(*amount));
    let fee = calculate_address_funding_from_asset_lock_min_required_fee(
        ADDRESS_FUNDING_FROM_ASSET_LOCK_INPUT_COUNT,
        addresses.len(),
        platform_version,
    );
    ceil_credits_to_duffs(explicit_outputs.saturating_add(fee))
}

fn ceil_credits_to_duffs(credits: Credits) -> u64 {
    credits / CREDITS_PER_DUFF + u64::from(!credits.is_multiple_of(CREDITS_PER_DUFF))
}

/// Pre-flight check for the recipient address map:
/// - Non-empty
/// - Exactly one `None`-amount entry (the remainder recipient)
/// - All addresses are P2PKH
/// - Ownership per `ownership` (see [`RecipientOwnership`])
///
/// Resolves the managed account once and delegates the actual rules to
/// the pure [`validate_recipient_map`], which is where the unit tests
/// live (no wallet construction needed to exercise the rules).
async fn validate_recipient_addresses(
    wallet: &PlatformAddressWallet,
    platform_account_index: u32,
    addresses: &BTreeMap<PlatformAddress, Option<Credits>>,
    ownership: RecipientOwnership,
) -> Result<(), PlatformWalletError> {
    // Shape checks before the lock. `validate_recipient_map` re-runs
    // them (it is self-contained so the tests can call it directly);
    // running them here too is what preserves the pre-existing error
    // precedence — a malformed recipient map is rejected with its own
    // typed error even when the wallet handle or the account is gone,
    // rather than being masked by `WalletNotFound` / `AddressSync`.
    validate_recipient_shape(addresses)?;

    let wm = wallet.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet.wallet_id).ok_or_else(|| {
        PlatformWalletError::WalletNotFound(format!(
            "Wallet {:?} not found in wallet manager",
            hex::encode(wallet.wallet_id)
        ))
    })?;
    let account = info
        .core_wallet
        .platform_payment_managed_account_at_index(platform_account_index)
        .ok_or_else(|| {
            PlatformWalletError::AddressSync(format!(
                "No platform payment account at index {}",
                platform_account_index
            ))
        })?;

    validate_recipient_map(addresses, ownership, platform_account_index, |p2pkh| {
        account.contains_platform_address(p2pkh)
    })
}

/// Ownership-independent half of the pre-flight: cardinality and
/// address-type rules that hold for every funding mode.
///
/// P2SH stays rejected for ALL recipients, including pure third-party
/// payees under [`RecipientOwnership::ExternalExplicitOutputs`].
/// Relaxing that for recipient-only outputs is a deliberate follow-up:
/// the FFI's `TryFrom<PlatformAddressFFI> for PlatformAddress` rejects
/// the P2SH discriminant outright, so lifting the restriction here
/// alone would not actually make P2SH reachable from the SDKs.
fn validate_recipient_shape(
    addresses: &BTreeMap<PlatformAddress, Option<Credits>>,
) -> Result<(), PlatformWalletError> {
    if addresses.is_empty() {
        return Err(PlatformWalletError::AddressOperation(
            "fund_from_asset_lock requires at least one recipient address".to_string(),
        ));
    }

    let none_count = addresses.values().filter(|v| v.is_none()).count();
    if none_count != 1 {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Exactly one address must have None balance (the funding recipient), found {}",
            none_count
        )));
    }

    for addr in addresses.keys() {
        if !matches!(addr, PlatformAddress::P2pkh(_)) {
            return Err(PlatformWalletError::AddressOperation(
                "Only P2PKH addresses are supported".to_string(),
            ));
        }
    }

    Ok(())
}

/// Pure recipient-map pre-flight, generic over the ownership oracle so
/// it can be unit-tested without standing up a `PlatformAddressWallet`.
///
/// `is_owned` answers "is this address a member of
/// `platform_account_index`?"; in production it is
/// `ManagedPlatformAccount::contains_platform_address`.
fn validate_recipient_map<F>(
    addresses: &BTreeMap<PlatformAddress, Option<Credits>>,
    ownership: RecipientOwnership,
    platform_account_index: u32,
    is_owned: F,
) -> Result<(), PlatformWalletError>
where
    F: Fn(&PlatformP2PKHAddress) -> bool,
{
    validate_recipient_shape(addresses)?;

    for (addr, amount) in addresses {
        let PlatformAddress::P2pkh(hash) = addr else {
            // Unreachable: `validate_recipient_shape` already rejected
            // every non-P2PKH address above. Kept as a total match
            // rather than an `unwrap` so a future third variant is a
            // compile-time prompt, not a panic.
            return Err(PlatformWalletError::AddressOperation(
                "Only P2PKH addresses are supported".to_string(),
            ));
        };
        let p2pkh = PlatformP2PKHAddress::new(*hash);

        // `None` == the remainder/change bucket. It must be ours in
        // BOTH modes: the asset lock is consumed in full, so this
        // output receives everything left over after the explicit
        // outputs and the fee.
        let is_remainder = amount.is_none();
        let must_be_owned = is_remainder || ownership == RecipientOwnership::AllOwned;
        if must_be_owned && !is_owned(&p2pkh) {
            return Err(PlatformWalletError::AddressNotFound(if is_remainder {
                format!(
                    "Remainder (change) address {} does not belong to platform account index {}; \
                     the remainder output absorbs the asset lock's leftover value and must be \
                     owned by the sender",
                    p2pkh, platform_account_index
                )
            } else {
                format!(
                    "Address {} does not belong to platform account index {}",
                    p2pkh, platform_account_index
                )
            }));
        }
    }
    Ok(())
}

/// Post-submit guard: confirm the proof-attested `address_infos` carry a
/// usable `AddressInfo` for every requested recipient.
///
/// A wholly-empty map, an entry whose value is `None`, or a recipient
/// not present in the map at all are each a DAPI / proof-verifier
/// contract violation — Platform accepted the transition, but the
/// proof omits credits for the caller's recipients. Returning `Ok`
/// here would let `consume_asset_lock` terminally destroy the only
/// resumable record for the L1 funding outpoint while one or more
/// recipients silently lose credits, which (since asset locks are
/// non-refundable) is permanent value loss.
fn validate_address_infos_complete(
    addresses: &BTreeMap<PlatformAddress, Option<Credits>>,
    address_infos: &AddressInfos,
) -> Result<(), PlatformWalletError> {
    let expected_recipient_count = addresses.len();
    if address_infos.is_empty() {
        return Err(PlatformWalletError::AddressSync(format!(
            "Address-funding ST succeeded but the proof returned no address infos \
             (expected {} recipient(s)); refusing to consume the asset lock with \
             no recorded credits",
            expected_recipient_count
        )));
    }

    let missing_recipients: Vec<String> = addresses
        .keys()
        .filter_map(|address| match address_infos.get(address) {
            Some(Some(_)) => None,
            _ => Some(format!("{address:?}")),
        })
        .collect();

    if !missing_recipients.is_empty() {
        return Err(PlatformWalletError::AddressSync(format!(
            "Address-funding ST succeeded but the proof omitted usable AddressInfo \
             for recipient(s): {}",
            missing_recipients.join(", ")
        )));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::PaymentDelivery;
    use crate::test_support::{fund_test_platform_wallet, test_platform_wallet_manager};
    use dash_sdk::query_types::AddressInfo;
    use dashcore::OutPoint;
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::ConsensusError;
    use dpp::version::LATEST_PLATFORM_VERSION;
    use key_wallet::account::account_collection::PlatformPaymentAccountKey;
    use std::sync::{Arc, Mutex};

    /// Minimum L1 asset-lock value that can pass DPP's count-based
    /// `AddressFundingFromAssetLock` admission-floor fee check.
    fn minimum_address_funding_asset_lock_duffs(
        output_count: usize,
        platform_version: &PlatformVersion,
    ) -> u64 {
        ceil_credits_to_duffs(calculate_address_funding_from_asset_lock_min_required_fee(
            ADDRESS_FUNDING_FROM_ASSET_LOCK_INPUT_COUNT,
            output_count,
            platform_version,
        ))
    }

    /// A payee's explicit output of `credits` and the remainder.
    fn payee_and_remainder(credits: Credits) -> BTreeMap<PlatformAddress, Option<Credits>> {
        BTreeMap::from([(p2pkh(0xBB), Some(credits)), (p2pkh(0xAA), None)])
    }

    /// The explicit output the floor tests pay: DPP's minimum output.
    fn min_output() -> Credits {
        LATEST_PLATFORM_VERSION
            .dpp
            .state_transitions
            .address_funds
            .min_output_amount
    }

    #[derive(Debug)]
    struct NullAddressSigner;

    #[async_trait::async_trait]
    impl Signer<PlatformAddress> for NullAddressSigner {
        async fn sign(
            &self,
            _key: &PlatformAddress,
            _data: &[u8],
        ) -> Result<dpp::platform_value::BinaryData, dpp::ProtocolError> {
            unreachable!("underfunded fresh asset lock must fail before address signing")
        }

        async fn sign_create_witness(
            &self,
            _key: &PlatformAddress,
            _data: &[u8],
        ) -> Result<dpp::address_funds::AddressWitness, dpp::ProtocolError> {
            unreachable!("underfunded fresh asset lock must fail before address signing")
        }

        fn can_sign_with(&self, _key: &PlatformAddress) -> bool {
            false
        }
    }

    struct NullAssetLockSigner;

    #[async_trait::async_trait]
    impl key_wallet::signer::Signer for NullAssetLockSigner {
        type Error = String;

        fn supported_methods(&self) -> &[key_wallet::signer::SignerMethod] {
            &[]
        }

        async fn sign_ecdsa(
            &self,
            _path: &key_wallet::DerivationPath,
            _sighash: [u8; 32],
        ) -> Result<
            (
                dashcore::crypto::ecdsa::EcdsaSignature,
                dashcore::crypto::ecdsa::EcdsaPublicKey,
            ),
            Self::Error,
        > {
            unreachable!("underfunded fresh asset lock must fail before asset-lock signing")
        }

        async fn public_key(
            &self,
            _path: &key_wallet::DerivationPath,
        ) -> Result<dashcore::crypto::ecdsa::EcdsaPublicKey, Self::Error> {
            unreachable!("underfunded fresh asset lock must fail before asset-lock signing")
        }
    }

    #[async_trait::async_trait]
    impl key_wallet::signer::ExtendedPubKeySigner for NullAssetLockSigner {
        async fn extended_public_key(
            &self,
            _path: &key_wallet::DerivationPath,
        ) -> Result<key_wallet::bip32::ExtendedPubKey, Self::Error> {
            unreachable!("underfunded fresh asset lock must fail before xpub export")
        }
    }

    fn p2pkh(b: u8) -> PlatformAddress {
        PlatformAddress::P2pkh([b; 20])
    }

    fn info(addr: PlatformAddress) -> AddressInfo {
        AddressInfo {
            address: addr,
            balance: 1_000,
            nonce: 0,
        }
    }

    /// Ownership oracle standing in for
    /// `ManagedPlatformAccount::contains_platform_address`: the byte
    /// tags in `owned` are the addresses the sender's account holds.
    fn owned(tags: &[u8]) -> impl Fn(&PlatformP2PKHAddress) -> bool + '_ {
        move |addr: &PlatformP2PKHAddress| {
            tags.iter()
                .any(|t| PlatformP2PKHAddress::new([*t; 20]) == *addr)
        }
    }

    fn check(
        addresses: &BTreeMap<PlatformAddress, Option<Credits>>,
        ownership: RecipientOwnership,
        owned_tags: &[u8],
    ) -> Result<(), PlatformWalletError> {
        validate_recipient_map(addresses, ownership, 0, owned(owned_tags))
    }

    /// Legacy behaviour is untouched: an explicit-amount output the
    /// sender does not own is still rejected before anything is
    /// broadcast. This is the safety property that motivated adding a
    /// second entry point rather than relaxing this one.
    #[test]
    fn all_owned_rejects_external_explicit_recipient() {
        let mut addresses = BTreeMap::new();
        addresses.insert(p2pkh(0xBB), Some(500)); // Bob — not ours
        addresses.insert(p2pkh(0xAA), None); // our change
        let err = check(&addresses, RecipientOwnership::AllOwned, &[0xAA])
            .expect_err("legacy mode must reject a third-party recipient");
        let msg = format!("{err}");
        assert!(
            msg.contains("does not belong to platform account index"),
            "unexpected error: {msg}"
        );
    }

    #[test]
    fn all_owned_accepts_fully_owned_recipient_set() {
        let mut addresses = BTreeMap::new();
        addresses.insert(p2pkh(0xAA), Some(500));
        addresses.insert(p2pkh(0xAB), None);
        check(&addresses, RecipientOwnership::AllOwned, &[0xAA, 0xAB])
            .expect("fully-owned set must pass in legacy mode");
    }

    /// The feature: Alice pays Bob an exact amount and keeps the
    /// remainder on an address of her own.
    #[test]
    fn external_accepts_external_explicit_with_owned_remainder() {
        let mut addresses = BTreeMap::new();
        addresses.insert(p2pkh(0xBB), Some(500)); // Bob — external
        addresses.insert(p2pkh(0xAA), None); // Alice's change
        check(
            &addresses,
            RecipientOwnership::ExternalExplicitOutputs,
            &[0xAA],
        )
        .expect("external explicit recipient with owned remainder must pass");
    }

    /// Multiple third-party payees in a single asset lock are fine —
    /// consensus places no cap on output count beyond the versioned
    /// maximum, and none of them need to be ours.
    #[test]
    fn external_accepts_several_external_explicit_recipients() {
        let mut addresses = BTreeMap::new();
        addresses.insert(p2pkh(0xBB), Some(500));
        addresses.insert(p2pkh(0xCC), Some(700));
        addresses.insert(p2pkh(0xAA), None);
        check(
            &addresses,
            RecipientOwnership::ExternalExplicitOutputs,
            &[0xAA],
        )
        .expect("multiple external recipients must pass");
    }

    /// The one ownership rule the external variant keeps: change comes
    /// home. A caller bug that put the third party in the remainder
    /// slot would hand them the WHOLE lock value, not the intended
    /// payment, so this stays a hard error.
    #[test]
    fn external_rejects_external_remainder() {
        let mut addresses = BTreeMap::new();
        addresses.insert(p2pkh(0xAA), Some(500)); // ours, explicit
        addresses.insert(p2pkh(0xBB), None); // Bob would get the change
        let err = check(
            &addresses,
            RecipientOwnership::ExternalExplicitOutputs,
            &[0xAA],
        )
        .expect_err("an unowned remainder must be rejected");
        let msg = format!("{err}");
        assert!(
            matches!(err, PlatformWalletError::AddressNotFound(_)),
            "expected AddressNotFound, got: {msg}"
        );
        assert!(
            msg.contains("Remainder (change) address"),
            "the error must name the remainder output: {msg}"
        );
    }

    /// A recipient set with no owned address at all still fails on the
    /// remainder rule — there is no path to "send everything away".
    #[test]
    fn external_rejects_when_nothing_is_owned() {
        let mut addresses = BTreeMap::new();
        addresses.insert(p2pkh(0xBB), Some(500));
        addresses.insert(p2pkh(0xCC), None);
        check(&addresses, RecipientOwnership::ExternalExplicitOutputs, &[])
            .expect_err("a wholly-external recipient set must be rejected");
    }

    #[test]
    fn rejects_p2sh_recipient_in_both_modes() {
        // P2SH explicit output, owned remainder. Rejected even in the
        // external mode, where ownership would otherwise not matter —
        // the address-type restriction is orthogonal to ownership and
        // relaxing it is a separate follow-up.
        let mut addresses = BTreeMap::new();
        addresses.insert(PlatformAddress::P2sh([0xBB; 20]), Some(500));
        addresses.insert(p2pkh(0xAA), None);
        for ownership in [
            RecipientOwnership::AllOwned,
            RecipientOwnership::ExternalExplicitOutputs,
        ] {
            let err = check(&addresses, ownership, &[0xAA])
                .expect_err("P2SH recipients must be rejected in every mode");
            assert!(
                format!("{err}").contains("Only P2PKH addresses are supported"),
                "{ownership:?}: unexpected error: {err}"
            );
        }
    }

    #[test]
    fn rejects_zero_remainders() {
        let mut addresses = BTreeMap::new();
        addresses.insert(p2pkh(0xAA), Some(500));
        addresses.insert(p2pkh(0xBB), Some(700));
        for ownership in [
            RecipientOwnership::AllOwned,
            RecipientOwnership::ExternalExplicitOutputs,
        ] {
            let err = check(&addresses, ownership, &[0xAA, 0xBB])
                .expect_err("a recipient set with no remainder must be rejected");
            assert!(
                format!("{err}").contains("found 0"),
                "unexpected error: {err}"
            );
        }
    }

    #[test]
    fn rejects_two_remainders() {
        let mut addresses = BTreeMap::new();
        addresses.insert(p2pkh(0xAA), None);
        addresses.insert(p2pkh(0xBB), None);
        for ownership in [
            RecipientOwnership::AllOwned,
            RecipientOwnership::ExternalExplicitOutputs,
        ] {
            let err = check(&addresses, ownership, &[0xAA, 0xBB])
                .expect_err("two remainders must be rejected");
            assert!(
                format!("{err}").contains("found 2"),
                "unexpected error: {err}"
            );
        }
    }

    #[test]
    fn rejects_empty_recipient_map() {
        let addresses = BTreeMap::new();
        for ownership in [
            RecipientOwnership::AllOwned,
            RecipientOwnership::ExternalExplicitOutputs,
        ] {
            let err = check(&addresses, ownership, &[])
                .expect_err("an empty recipient map must be rejected");
            assert!(
                format!("{err}").contains("at least one recipient address"),
                "unexpected error: {err}"
            );
        }
    }

    /// The consensus contract this whole flow hangs on:
    /// `ReduceOutput(i)` is resolved by consensus against the outputs
    /// `BTreeMap`'s key order (`PlatformAddress`'s derived `Ord`), and
    /// `remainder_fee_strategy` must name the `None` output's position
    /// in exactly that order.
    ///
    /// Both arrangements are pinned, because the hazard is asymmetric:
    /// a caller computing the index from its own array order happens to
    /// be right whenever the remainder is also first lexicographically,
    /// and silently wrong otherwise. The second case below is the one a
    /// list-order index gets wrong — with a third-party payee in the set
    /// it would charge the fee to the payee's explicit amount instead of
    /// the sender's change.
    #[test]
    fn remainder_fee_strategy_targets_the_remainder_output() {
        let alice = p2pkh(0x0A);
        let bob = p2pkh(0xBB);
        let carol = p2pkh(0xCC);

        // Case 1: the remainder sorts FIRST. Caller-supplied insertion
        // order deliberately lists it LAST.
        let mut addresses = BTreeMap::new();
        addresses.insert(bob, Some(500));
        addresses.insert(carol, Some(700));
        addresses.insert(alice, None);

        let keys: Vec<PlatformAddress> = addresses.keys().copied().collect();
        assert_eq!(
            keys,
            vec![alice, bob, carol],
            "BTreeMap must order by PlatformAddress's derived Ord"
        );

        let strategy = remainder_fee_strategy(&addresses).expect("one remainder");
        assert_eq!(strategy, vec![AddressFundsFeeStrategyStep::ReduceOutput(0)]);

        // Case 2: the remainder sorts LAST while the caller listed it
        // FIRST — the arrangement a naive array-position index gets
        // wrong (it would answer 0 and charge the fee to Alice's payee
        // output).
        let mut addresses = BTreeMap::new();
        addresses.insert(carol, None);
        addresses.insert(alice, Some(500));
        addresses.insert(bob, Some(700));

        let strategy = remainder_fee_strategy(&addresses).expect("one remainder");
        assert_eq!(strategy, vec![AddressFundsFeeStrategyStep::ReduceOutput(2)]);

        // Resolve the emitted index the way consensus does and confirm
        // it lands on the `None` bucket, not on a payee.
        let keys: Vec<PlatformAddress> = addresses.keys().copied().collect();
        let AddressFundsFeeStrategyStep::ReduceOutput(index) = strategy[0] else {
            panic!("expected a ReduceOutput step");
        };
        assert_eq!(keys[index as usize], carol);
        assert_eq!(addresses[&keys[index as usize]], None);
    }

    /// The remainder sitting in the MIDDLE of the lexicographic order —
    /// an index that is neither 0 nor `len - 1`, so it cannot be
    /// produced by an off-by-one or a "first"/"last" shortcut.
    #[test]
    fn remainder_fee_strategy_handles_a_middle_remainder() {
        let mut addresses = BTreeMap::new();
        addresses.insert(p2pkh(0xCC), Some(700));
        addresses.insert(p2pkh(0x0A), Some(500));
        addresses.insert(p2pkh(0xBB), None);
        addresses.insert(p2pkh(0xDD), Some(900));

        let strategy = remainder_fee_strategy(&addresses).expect("one remainder");
        assert_eq!(strategy, vec![AddressFundsFeeStrategyStep::ReduceOutput(1)]);

        let keys: Vec<PlatformAddress> = addresses.keys().copied().collect();
        assert_eq!(addresses[&keys[1]], None);
    }

    /// The preflight refuses an address-funding transition that is not
    /// active at the SDK's protocol version (it exists from version 11),
    /// before any asset lock exists; it passes on the first version that has
    /// it.
    #[test]
    fn should_refuse_a_funding_transition_inactive_at_the_sdk_protocol_version() {
        let addresses = payee_and_remainder(min_output());
        let strategy = remainder_fee_strategy(&addresses).expect("one remainder");

        let before = PlatformVersion::get(10).expect("protocol version 10");
        let refused = validate_funding_transition(&addresses, &strategy, before);
        assert!(
            matches!(
                &refused,
                Err(PlatformWalletError::Sdk(dash_sdk::Error::Protocol(
                    ProtocolError::StateTransitionError(
                        StateTransitionError::StateTransitionIsNotActiveError {
                            current_protocol_version: 10,
                            ..
                        }
                    )
                )))
            ),
            "got {refused:?}"
        );

        let first = PlatformVersion::get(11).expect("protocol version 11");
        validate_funding_transition(&addresses, &strategy, first)
            .expect("the transition is active from protocol version 11");
    }

    /// An SDK at a protocol version before the address-funding transition
    /// builds no asset lock for it: the refusal comes before any Core funds
    /// are committed.
    #[tokio::test]
    async fn should_build_no_lock_for_a_funding_transition_the_sdk_version_does_not_have() {
        use key_wallet::mnemonic::Mnemonic;
        use key_wallet::wallet::initialization::WalletAccountCreationOptions;

        let persister = Arc::new(RecipientRecordingPersister::new(
            crate::changeset::PersistenceCapabilities::EXTERNAL_PLATFORM_ADDRESS_FUNDING,
        ));
        let sdk = Arc::new(
            dash_sdk::SdkBuilder::new_mock()
                .with_network(dashcore::Network::Testnet)
                .with_version(PlatformVersion::get(10).expect("protocol version 10"))
                .build()
                .expect("mock sdk"),
        );
        let manager = Arc::new(crate::PlatformWalletManager::new(
            sdk,
            Arc::clone(&persister),
            Arc::new(crate::test_support::NoopTestEventHandler)
                as Arc<dyn crate::events::PlatformEventHandler>,
        ));
        let seed = Mnemonic::from_phrase(crate::test_support::TEST_PLATFORM_WALLET_MNEMONIC)
            .expect("valid test mnemonic")
            .to_seed("");
        let wallet = manager
            .create_wallet_from_seed_bytes(
                dashcore::Network::Testnet,
                &seed,
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .expect("create test wallet");
        let signer =
            fund_test_platform_wallet(wallet.wallet_manager(), &wallet.wallet_id(), 10_000_000)
                .await;
        let recipients = external_recipients(&wallet).await;
        let seen = Mutex::new(Vec::new());
        let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);

        let error = wallet
            .platform()
            .fund_from_asset_lock_external(
                AssetLockFunding::FromWalletBalance {
                    amount_duffs: 1_000_000,
                    account_index: 0,
                },
                0,
                recipients,
                &NullAddressSigner,
                &signer,
                None,
                Some(&observer),
            )
            .await
            .expect_err("the funding must be refused");

        assert!(
            matches!(
                error.dispatched_source(),
                PlatformWalletError::Sdk(dash_sdk::Error::Protocol(
                    ProtocolError::StateTransitionError(
                        StateTransitionError::StateTransitionIsNotActiveError { .. }
                    )
                ))
            ),
            "{error:?}"
        );
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{error:?}"
        );
        assert!(seen.into_inner().unwrap().is_empty(), "no lock was built");
        assert_eq!(persister.stored_rows(), 0, "no lock row was stored");
    }

    /// The preflight validates the transition generation the submission
    /// would build at `platform_version`; a generation this wallet cannot
    /// build is refused before the asset lock exists instead of after it.
    #[test]
    fn should_refuse_a_funding_transition_generation_the_preflight_cannot_build() {
        let mut addresses = BTreeMap::new();
        addresses.insert(p2pkh(0x0A), Some(1_000_000));
        addresses.insert(p2pkh(0xBB), None);
        let strategy = remainder_fee_strategy(&addresses).expect("one remainder");

        let latest = PlatformVersion::latest();
        validate_funding_transition(&addresses, &strategy, latest)
            .expect("the generation the latest version selects validates");

        let mut unknown = latest.clone();
        unknown
            .dpp
            .state_transition_conversion_versions
            .address_funding_from_asset_lock_transition = 1;
        let refused = validate_funding_transition(&addresses, &strategy, &unknown);
        assert!(
            matches!(
                refused,
                Err(PlatformWalletError::Sdk(dash_sdk::Error::Protocol(
                    ProtocolError::UnknownVersionMismatch { received: 1, .. }
                )))
            ),
            "got {refused:?}"
        );
    }

    /// P2SH sorts after every P2PKH (variant discriminant first), which
    /// is part of the ordering contract even though the pre-flight
    /// rejects P2SH recipients today. Pinned directly on the ordering
    /// helper so the rule survives any future relaxation of the
    /// address-type restriction.
    #[test]
    fn remainder_fee_strategy_orders_p2pkh_before_p2sh() {
        let mut addresses = BTreeMap::new();
        addresses.insert(PlatformAddress::P2sh([0x01; 20]), Some(500));
        addresses.insert(p2pkh(0xFF), None);

        let keys: Vec<PlatformAddress> = addresses.keys().copied().collect();
        assert_eq!(keys, vec![p2pkh(0xFF), PlatformAddress::P2sh([0x01; 20])]);

        let strategy = remainder_fee_strategy(&addresses).expect("one remainder");
        assert_eq!(strategy, vec![AddressFundsFeeStrategyStep::ReduceOutput(0)]);
    }

    /// No remainder at all is a typed error, never a panic and never a
    /// silent `ReduceOutput(0)` aimed at whichever payee sorts first.
    #[test]
    fn remainder_fee_strategy_rejects_a_map_with_no_remainder() {
        let mut addresses = BTreeMap::new();
        addresses.insert(p2pkh(0x0A), Some(500));
        addresses.insert(p2pkh(0xBB), Some(700));

        let err = remainder_fee_strategy(&addresses).expect_err("no remainder must be rejected");
        assert!(
            format!("{err}").contains("exactly one remainder"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn address_funding_floor_rounds_credits_up_to_duffs() {
        assert_eq!(ceil_credits_to_duffs(0), 0);
        assert_eq!(ceil_credits_to_duffs(CREDITS_PER_DUFF), 1);
        assert_eq!(ceil_credits_to_duffs(CREDITS_PER_DUFF + 1), 2);
    }

    #[test]
    fn address_funding_floor_uses_current_dpp_min_fee_for_output_count() {
        assert_eq!(
            minimum_address_funding_asset_lock_duffs(1, LATEST_PLATFORM_VERSION),
            56_000
        );
        assert_eq!(
            minimum_address_funding_asset_lock_duffs(2, LATEST_PLATFORM_VERSION),
            62_000
        );
    }

    /// The lock must hold the explicit outputs on top of the admission fee
    /// the remainder pays: Platform checks both against the lock's value
    /// only once the lock is on chain.
    #[test]
    fn should_require_the_explicit_outputs_on_top_of_the_admission_fee() {
        let fee = calculate_address_funding_from_asset_lock_min_required_fee(
            ADDRESS_FUNDING_FROM_ASSET_LOCK_INPUT_COUNT,
            2,
            LATEST_PLATFORM_VERSION,
        );
        let explicit = 1_000_000 * CREDITS_PER_DUFF + 1;
        assert_eq!(
            required_address_funding_asset_lock_duffs(
                &payee_and_remainder(explicit),
                LATEST_PLATFORM_VERSION
            ),
            ceil_credits_to_duffs(explicit + fee)
        );
        // Only the remainder: the count-based floor alone.
        assert_eq!(
            required_address_funding_asset_lock_duffs(
                &BTreeMap::from([(p2pkh(0xAA), None)]),
                LATEST_PLATFORM_VERSION
            ),
            minimum_address_funding_asset_lock_duffs(1, LATEST_PLATFORM_VERSION)
        );
        // A sum past u64 saturates instead of wrapping onto a small floor.
        let overflowing = BTreeMap::from([
            (p2pkh(1), Some(u64::MAX)),
            (p2pkh(2), Some(1)),
            (p2pkh(0xAA), None),
        ]);
        assert_eq!(
            required_address_funding_asset_lock_duffs(&overflowing, LATEST_PLATFORM_VERSION),
            ceil_credits_to_duffs(u64::MAX)
        );
    }

    /// An explicit output the lock could pay only by eating into the fee is
    /// refused, although the lock clears the count-based floor many times.
    #[test]
    fn should_refuse_a_fresh_lock_whose_value_the_explicit_outputs_exceed() {
        let amount_duffs = 1_000_000;
        let addresses = payee_and_remainder(amount_duffs * CREDITS_PER_DUFF);
        let funding = AssetLockFunding::FromWalletBalance {
            amount_duffs,
            account_index: 0,
        };

        let err = enforce_asset_lock_amount_covers_address_funding_floor(
            funding,
            &addresses,
            LATEST_PLATFORM_VERSION,
        )
        .expect_err("the outputs leave nothing for the fee");

        match err {
            PlatformWalletError::AssetLockInsufficientFunds {
                available,
                required,
            } => {
                assert_eq!(available, amount_duffs);
                assert_eq!(
                    required,
                    required_address_funding_asset_lock_duffs(&addresses, LATEST_PLATFORM_VERSION)
                );
                assert!(required > amount_duffs);
            }
            other => panic!("expected AssetLockInsufficientFunds, got {other:?}"),
        }
    }

    #[test]
    fn fresh_asset_lock_floor_rejects_undersized_exact_amount() {
        let addresses = payee_and_remainder(min_output());
        let required =
            required_address_funding_asset_lock_duffs(&addresses, LATEST_PLATFORM_VERSION);
        let funding = AssetLockFunding::FromWalletBalance {
            amount_duffs: required - 1,
            account_index: 0,
        };

        let err = enforce_asset_lock_amount_covers_address_funding_floor(
            funding,
            &addresses,
            LATEST_PLATFORM_VERSION,
        )
        .expect_err("fresh asset lock below the admission floor must be rejected");

        match err {
            PlatformWalletError::AssetLockInsufficientFunds {
                available,
                required: actual_required,
            } => {
                assert_eq!(available, required - 1);
                assert_eq!(actual_required, required);
            }
            other => panic!("expected AssetLockInsufficientFunds, got {other:?}"),
        }
    }

    #[test]
    fn fresh_asset_lock_floor_accepts_exact_minimum() {
        let addresses = payee_and_remainder(min_output());
        let required =
            required_address_funding_asset_lock_duffs(&addresses, LATEST_PLATFORM_VERSION);
        let funding = AssetLockFunding::FromWalletBalance {
            amount_duffs: required,
            account_index: 0,
        };

        let funding = enforce_asset_lock_amount_covers_address_funding_floor(
            funding,
            &addresses,
            LATEST_PLATFORM_VERSION,
        )
        .expect("DPP rejects only amounts below the admission floor");

        assert!(matches!(
            funding,
            AssetLockFunding::FromWalletBalance {
                amount_duffs,
                account_index: 0
            } if amount_duffs == required
        ));
    }

    #[test]
    fn address_funding_floor_is_installed_for_fresh_drain_builds() {
        use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingAccount;

        let addresses = payee_and_remainder(min_output());
        let required =
            required_address_funding_asset_lock_duffs(&addresses, LATEST_PLATFORM_VERSION);
        let funding = AssetLockFunding::DrainAccountBalance {
            account: AssetLockFundingAccount::Bip44 { account_index: 0 },
            minimum_lock_duffs: None,
        };

        let funding = enforce_asset_lock_amount_covers_address_funding_floor(
            funding,
            &addresses,
            LATEST_PLATFORM_VERSION,
        )
        .expect("drain builds should be floored before broadcast");

        match funding {
            AssetLockFunding::DrainAccountBalance {
                minimum_lock_duffs, ..
            } => assert_eq!(minimum_lock_duffs, Some(required)),
            other => panic!("expected DrainAccountBalance, got {other:?}"),
        }
    }

    #[test]
    fn address_funding_floor_preserves_higher_fresh_drain_floor() {
        use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingAccount;

        let addresses = payee_and_remainder(min_output());
        let required =
            required_address_funding_asset_lock_duffs(&addresses, LATEST_PLATFORM_VERSION);
        let higher_floor = required + 1;
        let funding = AssetLockFunding::DrainAccountBalance {
            account: AssetLockFundingAccount::Bip44 { account_index: 0 },
            minimum_lock_duffs: Some(higher_floor),
        };

        let funding = enforce_asset_lock_amount_covers_address_funding_floor(
            funding,
            &addresses,
            LATEST_PLATFORM_VERSION,
        )
        .expect("caller-supplied drain floors should survive when stricter");

        match funding {
            AssetLockFunding::DrainAccountBalance {
                minimum_lock_duffs, ..
            } => assert_eq!(minimum_lock_duffs, Some(higher_floor)),
            other => panic!("expected DrainAccountBalance, got {other:?}"),
        }
    }

    #[test]
    fn address_funding_floor_does_not_block_existing_asset_lock_resume() {
        let addresses = payee_and_remainder(min_output());
        let funding = AssetLockFunding::FromExistingAssetLock {
            out_point: dashcore::OutPoint::null(),
            consume_invitation_voucher: false,
        };

        let funding = enforce_asset_lock_amount_covers_address_funding_floor(
            funding,
            &addresses,
            LATEST_PLATFORM_VERSION,
        )
        .expect("existing locks are resumed rather than pre-sized");

        assert!(matches!(
            funding,
            AssetLockFunding::FromExistingAssetLock {
                out_point,
                consume_invitation_voucher: false
            } if out_point == dashcore::OutPoint::null()
        ));
    }

    #[tokio::test]
    async fn fund_from_asset_lock_rejects_underfloor_fresh_lock_before_broadcast() {
        let (manager, wallet_id) = crate::test_support::test_platform_wallet_manager().await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet handle");
        let address = wallet
            .platform()
            .next_unused_receive_address(
                key_wallet::account::account_collection::PlatformPaymentAccountKey {
                    account: 0,
                    key_class: 0,
                },
            )
            .await
            .expect("owned platform payment address");
        let required = minimum_address_funding_asset_lock_duffs(1, LATEST_PLATFORM_VERSION);
        let mut addresses = BTreeMap::new();
        addresses.insert(address, None);

        let err = wallet
            .platform()
            .fund_from_asset_lock(
                AssetLockFunding::FromWalletBalance {
                    amount_duffs: required - 1,
                    account_index: 0,
                },
                0,
                addresses,
                vec![],
                &NullAddressSigner,
                &NullAssetLockSigner,
                None,
                None,
            )
            .await
            .expect_err("underfloor fresh asset lock must fail before broadcast");

        match err {
            PlatformWalletError::AssetLockInsufficientFunds {
                available,
                required: actual_required,
            } => {
                assert_eq!(available, required - 1);
                assert_eq!(actual_required, required);
            }
            other => panic!("expected AssetLockInsufficientFunds, got {other:?}"),
        }
    }

    /// The public entry point hands its `on_asset_lock_built` to the lock
    /// builder: the caller hears the outpoint of the lock it built, here one
    /// the never-started SPV client refuses to send, so the lock is untracked
    /// again when the call fails.
    #[tokio::test]
    async fn should_report_the_built_lock_to_the_caller_of_fund_from_asset_lock() {
        let (manager, wallet_id) = test_platform_wallet_manager().await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet handle");
        let signer =
            fund_test_platform_wallet(wallet.wallet_manager(), &wallet_id, 10_000_000).await;
        let address = wallet
            .platform()
            .next_unused_receive_address(PlatformPaymentAccountKey {
                account: 0,
                key_class: 0,
            })
            .await
            .expect("owned platform payment address");
        let mut addresses = BTreeMap::new();
        addresses.insert(address, None);
        let seen = Mutex::new(Vec::new());
        let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);

        let error = wallet
            .platform()
            .fund_from_asset_lock(
                AssetLockFunding::FromWalletBalance {
                    amount_duffs: minimum_address_funding_asset_lock_duffs(
                        1,
                        LATEST_PLATFORM_VERSION,
                    ),
                    account_index: 0,
                },
                0,
                addresses,
                vec![],
                &NullAddressSigner,
                &signer,
                None,
                Some(&observer),
            )
            .await
            .expect_err("a lock the SPV client refuses to send must fail the call");

        let seen = seen.into_inner().unwrap();
        assert_eq!(seen.len(), 1, "{error:?}");
        let wm = wallet.wallet_manager().read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("wallet registered");
        assert!(!info.tracked_asset_locks.contains_key(&seen[0]));
    }

    /// The same pass-through for the third-party entry point, whose
    /// remainder output is the wallet's own address. Its backend keeps the
    /// recipients, which an external funding requires.
    #[tokio::test]
    async fn should_report_the_built_lock_to_the_caller_of_fund_from_asset_lock_external() {
        let (manager, wallet_id) = crate::test_support::test_platform_wallet_manager_with(
            Arc::new(RecipientRecordingPersister::new(
                crate::changeset::PersistenceCapabilities::EXTERNAL_PLATFORM_ADDRESS_FUNDING,
            )),
        )
        .await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet handle");
        let signer =
            fund_test_platform_wallet(wallet.wallet_manager(), &wallet_id, 10_000_000).await;
        let address = wallet
            .platform()
            .next_unused_receive_address(PlatformPaymentAccountKey {
                account: 0,
                key_class: 0,
            })
            .await
            .expect("owned platform payment address");
        let mut addresses = BTreeMap::new();
        addresses.insert(address, None);
        let seen = Mutex::new(Vec::new());
        let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);

        let error = wallet
            .platform()
            .fund_from_asset_lock_external(
                AssetLockFunding::FromWalletBalance {
                    amount_duffs: minimum_address_funding_asset_lock_duffs(
                        1,
                        LATEST_PLATFORM_VERSION,
                    ),
                    account_index: 0,
                },
                0,
                addresses,
                &NullAddressSigner,
                &signer,
                None,
                Some(&observer),
            )
            .await
            .expect_err("a lock the SPV client refuses to send must fail the call");

        let seen = seen.into_inner().unwrap();
        assert_eq!(seen.len(), 1, "{error:?}");
        let wm = wallet.wallet_manager().read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("wallet registered");
        assert!(!info.tracked_asset_locks.contains_key(&seen[0]));
    }

    /// Runs `fund_from_asset_lock_external` on a funded wallet with `explicit`
    /// third-party outputs plus the wallet's own remainder address, and
    /// returns the error together with every lock the builder reported.
    async fn fund_external_with_explicit_outputs(
        explicit: BTreeMap<PlatformAddress, Option<Credits>>,
    ) -> (PlatformWalletError, Vec<OutPoint>) {
        let (manager, wallet_id) = test_platform_wallet_manager().await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet handle");
        let signer =
            fund_test_platform_wallet(wallet.wallet_manager(), &wallet_id, 100_000_000).await;
        let remainder = wallet
            .platform()
            .next_unused_receive_address(PlatformPaymentAccountKey {
                account: 0,
                key_class: 0,
            })
            .await
            .expect("owned platform payment address");
        let mut addresses = explicit;
        addresses.insert(remainder, None);
        let output_count = addresses.len();
        let seen = Mutex::new(Vec::new());
        let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);

        let error = wallet
            .platform()
            .fund_from_asset_lock_external(
                AssetLockFunding::FromWalletBalance {
                    amount_duffs: minimum_address_funding_asset_lock_duffs(
                        output_count,
                        LATEST_PLATFORM_VERSION,
                    ),
                    account_index: 0,
                },
                0,
                addresses,
                &NullAddressSigner,
                &signer,
                None,
                Some(&observer),
            )
            .await
            .expect_err("the call must fail");
        (error, seen.into_inner().unwrap())
    }

    /// An explicit output below DPP's `min_output_amount` would be rejected
    /// by the SDK's structure check after the lock is broadcast, so it is
    /// rejected before any lock is built.
    #[tokio::test]
    async fn should_refuse_an_external_output_below_the_minimum_before_building_a_lock() {
        let min_output_amount = LATEST_PLATFORM_VERSION
            .dpp
            .state_transitions
            .address_funds
            .min_output_amount;
        let mut explicit = BTreeMap::new();
        explicit.insert(p2pkh(0xBB), Some(min_output_amount - 1));

        let (error, built) = fund_external_with_explicit_outputs(explicit).await;

        assert!(built.is_empty(), "a lock was built: {error:?}");
        assert!(
            matches!(
                error.dispatched_source().consensus_error(),
                Some(ConsensusError::BasicError(
                    BasicError::OutputBelowMinimumError(_)
                ))
            ),
            "unexpected error: {error:?}"
        );
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{error:?}"
        );
    }

    /// More outputs than DPP's `max_address_outputs` would be rejected by the
    /// SDK's structure check after the lock is broadcast, so the map is
    /// rejected before any lock is built.
    #[tokio::test]
    async fn should_refuse_too_many_external_outputs_before_building_a_lock() {
        let max_outputs = LATEST_PLATFORM_VERSION
            .dpp
            .state_transitions
            .max_address_outputs;
        let min_output_amount = LATEST_PLATFORM_VERSION
            .dpp
            .state_transitions
            .address_funds
            .min_output_amount;
        // `max_outputs` explicit outputs plus the remainder: one too many.
        let explicit: BTreeMap<_, _> = (0..max_outputs)
            .map(|i| {
                let mut hash = [0xBB; 20];
                hash[..2].copy_from_slice(&i.to_be_bytes());
                (PlatformAddress::P2pkh(hash), Some(min_output_amount))
            })
            .collect();

        let (error, built) = fund_external_with_explicit_outputs(explicit).await;

        assert!(built.is_empty(), "a lock was built: {error:?}");
        assert!(
            matches!(
                error.dispatched_source().consensus_error(),
                Some(ConsensusError::BasicError(
                    BasicError::TransitionOverMaxOutputsError(_)
                ))
            ),
            "unexpected error: {error:?}"
        );
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{error:?}"
        );
    }

    /// Runs `fund_from_asset_lock_external` with `funding` on a wallet holding
    /// 1 DASH, paying `explicit` credits to a third party with the wallet's
    /// own remainder address. Returns the error, every lock the builder
    /// reported (it reports a lock once it is tracked, before it is sent) and
    /// how many locks the wallet tracks afterwards.
    async fn fund_external_paying(
        funding: AssetLockFunding,
        explicit: Credits,
    ) -> (PlatformWalletError, Vec<OutPoint>, usize) {
        let (manager, wallet_id) = crate::test_support::test_platform_wallet_manager_with(
            Arc::new(RecipientRecordingPersister::new(
                crate::changeset::PersistenceCapabilities::EXTERNAL_PLATFORM_ADDRESS_FUNDING,
            )),
        )
        .await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet handle");
        let signer =
            fund_test_platform_wallet(wallet.wallet_manager(), &wallet_id, 100_000_000).await;
        let remainder = wallet
            .platform()
            .next_unused_receive_address(PlatformPaymentAccountKey {
                account: 0,
                key_class: 0,
            })
            .await
            .expect("owned platform payment address");
        let addresses = BTreeMap::from([(p2pkh(0xBB), Some(explicit)), (remainder, None)]);
        let seen = Mutex::new(Vec::new());
        let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);

        let error = wallet
            .platform()
            .fund_from_asset_lock_external(
                funding,
                0,
                addresses,
                &NullAddressSigner,
                &signer,
                None,
                Some(&observer),
            )
            .await
            .expect_err("the call must fail");
        let wm = wallet.wallet_manager().read().await;
        let tracked = wm
            .get_wallet_info(&wallet_id)
            .expect("wallet registered")
            .tracked_asset_locks
            .len();
        (error, seen.into_inner().unwrap(), tracked)
    }

    /// Explicit outputs above what the lock can pay past the fee would be
    /// refused by Platform only after the lock is broadcast (with a penalty
    /// charged to it), leaving it pinned to a payment it cannot make. A fixed
    /// amount is refused before any lock is built.
    #[tokio::test]
    async fn should_refuse_explicit_outputs_over_the_lock_value_before_building_a_lock() {
        let amount_duffs = 1_000_000;
        let explicit = amount_duffs * CREDITS_PER_DUFF;

        let (error, built, tracked) = fund_external_paying(
            AssetLockFunding::FromWalletBalance {
                amount_duffs,
                account_index: 0,
            },
            explicit,
        )
        .await;

        assert!(built.is_empty(), "a lock was built: {error:?}");
        assert_eq!(tracked, 0, "a lock was recorded: {error:?}");
        match error {
            PlatformWalletError::AssetLockInsufficientFunds {
                available,
                required,
            } => {
                assert_eq!(available, amount_duffs);
                assert!(required > amount_duffs, "{required}");
            }
            other => panic!("expected AssetLockInsufficientFunds, got {other:?}"),
        }
    }

    /// A drain's value is known only once it is built: explicit outputs the
    /// drained lock cannot pay past the fee abandon the built lock before it
    /// is tracked or broadcast.
    #[tokio::test]
    async fn should_abandon_a_drain_the_explicit_outputs_exceed_before_broadcast() {
        use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingAccount;

        // The whole 1 DASH balance: more than the drained lock, which pays
        // the Core fee out of it.
        let explicit = 100_000_000 * CREDITS_PER_DUFF;

        let (error, built, tracked) = fund_external_paying(
            AssetLockFunding::DrainAccountBalance {
                account: AssetLockFundingAccount::Bip44 { account_index: 0 },
                minimum_lock_duffs: None,
            },
            explicit,
        )
        .await;

        assert!(built.is_empty(), "a lock was tracked: {error:?}");
        assert_eq!(tracked, 0, "a lock was recorded: {error:?}");
        // Refused at coin selection (the balance cannot cover the lock and
        // its fee) or at the drain's own minimum: nothing is built either way.
        assert!(
            matches!(
                &error,
                PlatformWalletError::AssetLockInsufficientFunds { .. }
            ) || matches!(
                &error,
                PlatformWalletError::AssetLockTransaction(message)
                    if message.contains("below the required minimum")
                        && message.contains("nothing was broadcast")
            ),
            "unexpected error: {error:?}"
        );
    }

    #[test]
    fn rejects_empty_address_infos_for_non_empty_recipients() {
        let mut addresses = BTreeMap::new();
        addresses.insert(p2pkh(1), None);
        let address_infos: AddressInfos = AddressInfos::new();
        let err = validate_address_infos_complete(&addresses, &address_infos)
            .expect_err("empty address_infos must be rejected");
        let msg = format!("{}", err);
        assert!(
            msg.contains("returned no address infos"),
            "unexpected error: {msg}"
        );
    }

    #[test]
    fn rejects_recipient_with_none_address_info() {
        // The proof contract violation we actually hit in practice:
        // proof carries the recipient key but with a `None` value.
        // Pre-fix, this slipped past the inline `is_empty()` guard
        // and the asset lock got consumed regardless.
        let mut addresses = BTreeMap::new();
        addresses.insert(p2pkh(1), None);
        let mut address_infos: AddressInfos = AddressInfos::new();
        address_infos.insert(p2pkh(1), None);
        let err = validate_address_infos_complete(&addresses, &address_infos)
            .expect_err("None info must be rejected");
        let msg = format!("{}", err);
        assert!(
            msg.contains("omitted usable AddressInfo"),
            "unexpected: {msg}"
        );
    }

    #[test]
    fn rejects_recipient_absent_from_address_infos() {
        // Multi-recipient case: proof present for one address but
        // missing the other entirely. Without the per-recipient
        // check, this would also silently consume the lock with
        // partial crediting.
        let mut addresses = BTreeMap::new();
        addresses.insert(p2pkh(1), Some(500));
        addresses.insert(p2pkh(2), None);
        let mut address_infos: AddressInfos = AddressInfos::new();
        address_infos.insert(p2pkh(1), Some(info(p2pkh(1))));
        let err = validate_address_infos_complete(&addresses, &address_infos)
            .expect_err("missing recipient must be rejected");
        let msg = format!("{}", err);
        assert!(
            msg.contains("omitted usable AddressInfo"),
            "unexpected: {msg}"
        );
    }

    #[test]
    fn accepts_every_recipient_with_some_address_info() {
        let mut addresses = BTreeMap::new();
        addresses.insert(p2pkh(1), Some(500));
        addresses.insert(p2pkh(2), None);
        let mut address_infos: AddressInfos = AddressInfos::new();
        address_infos.insert(p2pkh(1), Some(info(p2pkh(1))));
        address_infos.insert(p2pkh(2), Some(info(p2pkh(2))));
        validate_address_infos_complete(&addresses, &address_infos)
            .expect("complete proof must pass");
    }

    /// What a backend saw, in order: each asset-lock changeset it was handed
    /// and each flush.
    #[derive(Debug)]
    enum Recorded {
        Store(crate::changeset::AssetLockChangeSet),
        Flush,
    }

    /// Records asset-lock rounds and attests `capabilities`.
    struct RecipientRecordingPersister {
        capabilities: crate::changeset::PersistenceCapabilities,
        events: Mutex<Vec<Recorded>>,
    }

    impl RecipientRecordingPersister {
        fn new(capabilities: crate::changeset::PersistenceCapabilities) -> Self {
            Self {
                capabilities,
                events: Mutex::new(Vec::new()),
            }
        }

        /// The first stored row for `out_point`, and whether a flush
        /// followed it before any other asset-lock round.
        fn first_row(
            &self,
            out_point: &OutPoint,
        ) -> Option<(crate::changeset::AssetLockEntry, bool)> {
            let events = self.events.lock().unwrap();
            let index = events.iter().position(|event| {
                matches!(event, Recorded::Store(cs) if cs.asset_locks.contains_key(out_point))
            })?;
            let Recorded::Store(cs) = &events[index] else {
                unreachable!("position matched a store")
            };
            let flushed_next = matches!(events.get(index + 1), Some(Recorded::Flush));
            Some((cs.asset_locks[out_point].clone(), flushed_next))
        }

        fn stored_rows(&self) -> usize {
            self.events
                .lock()
                .unwrap()
                .iter()
                .filter(|event| matches!(event, Recorded::Store(cs) if !cs.asset_locks.is_empty()))
                .count()
        }
    }

    impl crate::changeset::PlatformWalletPersistence for RecipientRecordingPersister {
        fn persistence_capabilities(&self) -> crate::changeset::PersistenceCapabilities {
            self.capabilities
        }

        fn store(
            &self,
            _wallet_id: crate::wallet::platform_wallet::WalletId,
            changeset: crate::changeset::PlatformWalletChangeSet,
        ) -> Result<(), crate::changeset::PersistenceError> {
            if let Some(asset_locks) = changeset.asset_locks {
                self.events
                    .lock()
                    .unwrap()
                    .push(Recorded::Store(asset_locks));
            }
            Ok(())
        }

        fn flush(
            &self,
            _wallet_id: crate::wallet::platform_wallet::WalletId,
        ) -> Result<(), crate::changeset::PersistenceError> {
            self.events.lock().unwrap().push(Recorded::Flush);
            Ok(())
        }

        fn load(
            &self,
        ) -> Result<crate::changeset::ClientStartState, crate::changeset::PersistenceError>
        {
            Ok(crate::changeset::ClientStartState::default())
        }
    }

    /// An external payment of 1_000_000 credits to a third party, with the
    /// wallet's own next address as the remainder.
    async fn external_recipients(
        wallet: &crate::wallet::PlatformWallet,
    ) -> BTreeMap<PlatformAddress, Option<Credits>> {
        let remainder = wallet
            .platform()
            .next_unused_receive_address(PlatformPaymentAccountKey {
                account: 0,
                key_class: 0,
            })
            .await
            .expect("owned platform payment address");
        BTreeMap::from([(remainder, None), (p2pkh(0x77), Some(1_000_000))])
    }

    /// A wallet over `persister` funded with 0.1 DASH, and its signer.
    async fn funded_wallet_over(
        persister: Arc<RecipientRecordingPersister>,
    ) -> (
        Arc<crate::PlatformWalletManager<RecipientRecordingPersister>>,
        Arc<crate::wallet::PlatformWallet>,
        crate::test_support::WalletSigner,
    ) {
        let (manager, wallet_id) =
            crate::test_support::test_platform_wallet_manager_with(persister).await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet handle");
        let signer =
            fund_test_platform_wallet(wallet.wallet_manager(), &wallet_id, 10_000_000).await;
        (manager, wallet, signer)
    }

    /// The capabilities of a backend that keeps an external payment's
    /// recipients and writes its row: what every in-tree backend attests.
    fn external_payment_backend() -> crate::changeset::PersistenceCapabilities {
        crate::changeset::PersistenceCapabilities::EXTERNAL_PLATFORM_ADDRESS_FUNDING
            .union(crate::changeset::PersistenceCapabilities::TRACKED_ASSET_LOCKS)
    }

    /// Builds an external payment on a backend attesting
    /// `external_payment_backend()`, with an `on_asset_lock_built`
    /// observer that records nothing (as a host callback that threw would).
    /// Returns the wallet, the backend, the recipients and the row the
    /// backend stored for the built lock.
    async fn external_payment_with_recorded_row() -> (
        Arc<crate::PlatformWalletManager<RecipientRecordingPersister>>,
        Arc<crate::wallet::PlatformWallet>,
        Arc<RecipientRecordingPersister>,
        BTreeMap<PlatformAddress, Option<Credits>>,
        crate::changeset::AssetLockEntry,
        crate::test_support::WalletSigner,
    ) {
        external_payment_with_recorded_row_over(external_payment_backend()).await
    }

    /// [`external_payment_with_recorded_row`] on a backend attesting
    /// `capabilities`.
    async fn external_payment_with_recorded_row_over(
        capabilities: crate::changeset::PersistenceCapabilities,
    ) -> (
        Arc<crate::PlatformWalletManager<RecipientRecordingPersister>>,
        Arc<crate::wallet::PlatformWallet>,
        Arc<RecipientRecordingPersister>,
        BTreeMap<PlatformAddress, Option<Credits>>,
        crate::changeset::AssetLockEntry,
        crate::test_support::WalletSigner,
    ) {
        let persister = Arc::new(RecipientRecordingPersister::new(capabilities));
        let (manager, wallet, signer) = funded_wallet_over(persister.clone()).await;
        let (recipients, row) = record_external_payment(&wallet, &persister, &signer).await;
        (manager, wallet, persister, recipients, row, signer)
    }

    /// Builds an external payment from account 0 of `wallet` that the
    /// never-started SPV client refuses to send, and returns its recipients
    /// and the row `persister` stored for it.
    async fn record_external_payment(
        wallet: &crate::wallet::PlatformWallet,
        persister: &RecipientRecordingPersister,
        signer: &crate::test_support::WalletSigner,
    ) -> (
        BTreeMap<PlatformAddress, Option<Credits>>,
        crate::changeset::AssetLockEntry,
    ) {
        let recipients = external_recipients(wallet).await;
        let seen = Mutex::new(Vec::new());
        // The host's callback records nothing: recoverability must not
        // depend on it.
        let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);

        wallet
            .platform()
            .fund_from_asset_lock_external(
                AssetLockFunding::FromWalletBalance {
                    amount_duffs: 1_000_000,
                    account_index: 0,
                },
                0,
                recipients.clone(),
                &NullAddressSigner,
                signer,
                None,
                Some(&observer),
            )
            .await
            .expect_err("the never-started SPV client refuses to send");
        let built = seen.into_inner().unwrap();
        assert_eq!(built.len(), 1);
        let (row, flushed) = persister
            .first_row(&built[0])
            .expect("the built lock's row was stored");
        assert!(flushed, "the row must be flushed before the lock is sent");
        (recipients, row)
    }

    /// An external payment records its recipients on the lock row and
    /// flushes it before the lock is sent, whatever the host's built-lock
    /// callback did with the outpoint.
    #[tokio::test]
    async fn should_record_the_external_recipients_durably_before_the_lock_is_sent() {
        let (_manager, _wallet, _persister, recipients, row, _signer) =
            external_payment_with_recorded_row().await;
        assert_eq!(
            row.platform_address_recipients,
            Some(PlatformAddressRecipients::new(recipients).unwrap())
        );
        assert_eq!(
            row.funding_type,
            AssetLockFundingType::AssetLockAddressTopUp
        );
    }

    /// An owned funding records no recipients and keeps its best-effort row.
    #[tokio::test]
    async fn should_record_no_recipients_for_an_owned_top_up() {
        let persister = Arc::new(RecipientRecordingPersister::new(
            crate::changeset::PersistenceCapabilities::EXTERNAL_PLATFORM_ADDRESS_FUNDING,
        ));
        let (_manager, wallet, signer) = funded_wallet_over(persister.clone()).await;
        let mut recipients = external_recipients(&wallet).await;
        recipients.retain(|_, amount| amount.is_none());
        let seen = Mutex::new(Vec::new());
        let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);
        wallet
            .platform()
            .fund_from_asset_lock(
                AssetLockFunding::FromWalletBalance {
                    amount_duffs: 1_000_000,
                    account_index: 0,
                },
                0,
                recipients,
                vec![],
                &NullAddressSigner,
                &signer,
                None,
                Some(&observer),
            )
            .await
            .expect_err("the never-started SPV client refuses to send");
        let built = seen.into_inner().unwrap();
        let (row, _) = persister.first_row(&built[0]).expect("row stored");
        assert_eq!(row.platform_address_recipients, None);
    }

    /// A backend that would lose the recipients across a restart, or keep
    /// them apart from the lock's row or its funding key, gets no external
    /// funding: nothing is built, stored or reported, and the refusal names
    /// what is missing.
    #[tokio::test]
    async fn should_refuse_an_external_funding_on_a_backend_that_cannot_keep_its_recipients() {
        use crate::changeset::PersistenceCapabilities as C;
        let without = |dropped: C| {
            C::from_bits_retain(C::EXTERNAL_PLATFORM_ADDRESS_FUNDING.bits() & !dropped.bits())
        };
        for (declared, missing) in [
            (
                C::ASSET_LOCK_IDENTITY_RECIPIENTS,
                "asset_lock_platform_address_recipients",
            ),
            (without(C::ATOMIC_CHANGESETS), "atomic_changesets"),
            (
                without(C::ASSET_LOCK_FUNDING_INDICES),
                "asset_lock_funding_indices",
            ),
        ] {
            let persister = Arc::new(RecipientRecordingPersister::new(declared));
            let (_manager, wallet, signer) = funded_wallet_over(persister.clone()).await;
            let recipients = external_recipients(&wallet).await;
            let seen = Mutex::new(Vec::new());
            let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);

            let error = wallet
                .platform()
                .fund_from_asset_lock_external(
                    AssetLockFunding::FromWalletBalance {
                        amount_duffs: 1_000_000,
                        account_index: 0,
                    },
                    0,
                    recipients,
                    &NullAddressSigner,
                    &signer,
                    None,
                    Some(&observer),
                )
                .await
                .expect_err("the funding must be refused");

            assert!(
                matches!(error.dispatched_source(), PlatformWalletError::Persistence(message)
                    if message.contains(missing)),
                "{missing}: {error:?}"
            );
            // Refused before anything was built: nothing was sent and no
            // lock is held, so the host corrects the request.
            assert_eq!(
                error.payment_delivery(),
                PaymentDelivery::NotSent,
                "{missing}: {error:?}"
            );
            assert!(
                seen.into_inner().unwrap().is_empty(),
                "{missing}: no lock was built"
            );
            assert_eq!(
                persister.stored_rows(),
                0,
                "{missing}: no lock row was stored"
            );
            let wm = wallet.wallet_manager().read().await;
            assert!(
                wm.get_wallet_info(&wallet.wallet_id())
                    .expect("wallet registered")
                    .tracked_asset_locks
                    .is_empty(),
                "{missing}"
            );
        }
    }

    /// Re-installs `row` as a tracked lock whose Core finality is proven, as
    /// a restart finds an external payment whose Platform submit failed.
    async fn restart_with_failed_submit(
        wallet: &crate::wallet::PlatformWallet,
        row: &crate::changeset::AssetLockEntry,
    ) {
        use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
        let mut wm = wallet.wallet_manager().write().await;
        let info = wm
            .get_wallet_info_mut(&wallet.wallet_id())
            .expect("wallet registered");
        info.tracked_asset_locks.insert(
            row.out_point,
            crate::wallet::asset_lock::tracked::TrackedAssetLock {
                operation_id: row.operation_id,
                out_point: row.out_point,
                transaction: row.transaction.clone(),
                account_index: row.account_index,
                funding_type: row.funding_type,
                identity_index: row.identity_index,
                amount: row.amount_duffs,
                status: row.status.clone(),
                proof: Some(dpp::prelude::AssetLockProof::Chain(ChainAssetLockProof {
                    core_chain_locked_height: 42,
                    out_point: row.out_point,
                })),
                shielded_recipient: row.shielded_recipient,
                identity_recipient: row.identity_recipient,
                platform_address_recipients: row.platform_address_recipients.clone(),
            },
        );
    }

    /// `row` as a restart finds it after the lock was chain-locked.
    fn chain_locked(mut row: crate::changeset::AssetLockEntry) -> crate::changeset::AssetLockEntry {
        row.status = crate::AssetLockStatus::ChainLocked;
        row
    }

    /// After a restart, an external payment whose Platform submit failed
    /// cannot be resumed as an owned top-up (which would refund the sender),
    /// nor to other recipients. The refusal leaves the lock tracked and
    /// unconsumed, and the recorded recipients still resolve it.
    #[tokio::test]
    async fn should_refuse_an_owned_resume_of_an_external_payment_after_restart() {
        let (_manager, wallet, _persister, recipients, row, signer) =
            external_payment_with_recorded_row().await;
        restart_with_failed_submit(&wallet, &chain_locked(row.clone())).await;
        let resume = || AssetLockFunding::FromExistingAssetLock {
            out_point: row.out_point,
            consume_invitation_voucher: false,
        };
        let recorded = PlatformAddressRecipients::new(recipients.clone()).unwrap();

        let mut owned = recipients.clone();
        owned.retain(|_, amount| amount.is_none());
        let refused = wallet
            .platform()
            .fund_from_asset_lock(
                resume(),
                0,
                owned,
                vec![],
                &NullAddressSigner,
                &signer,
                None,
                None,
            )
            .await
            .expect_err("an owned resume of an external payment must be refused");
        assert!(
            matches!(
                &refused,
                PlatformWalletError::AssetLockPlatformAddressRecipientMismatch {
                    out_point,
                    recorded: r,
                } if *out_point == row.out_point && **r == recorded
            ),
            "{refused:?}"
        );

        let mut redirected = recipients.clone();
        redirected.remove(&p2pkh(0x77));
        redirected.insert(p2pkh(0x78), Some(1_000_000));
        let refused = wallet
            .platform()
            .fund_from_asset_lock_external(
                resume(),
                0,
                redirected,
                &NullAddressSigner,
                &signer,
                None,
                None,
            )
            .await
            .expect_err("an external resume to other recipients must be refused");
        assert!(
            matches!(
                refused,
                PlatformWalletError::AssetLockPlatformAddressRecipientMismatch { .. }
            ),
            "{refused:?}"
        );

        let tracked = wallet.platform().asset_locks.list_tracked_locks().await;
        let lock = tracked
            .iter()
            .find(|lock| lock.out_point == row.out_point)
            .expect("a refused resume leaves the lock tracked");
        assert!(!lock.status.is_consumed());

        let resolved = wallet
            .platform()
            .asset_locks
            .resolve_funding_with_is_timeout_fallback(
                resume(),
                AssetLockFundingType::AssetLockAddressTopUp,
                0,
                Some(AssetLockRecipient::PlatformAddresses(recorded)),
                &signer,
                None,
            )
            .await
            .expect("the recorded recipients resume the lock");
        assert!(matches!(
            resolved,
            FundingResolution::Resolved(ResolvedFunding {
                tracked_out_point: Some(out_point),
                ..
            }) if out_point == row.out_point
        ));
    }

    /// A Platform-address lock that records no recipients (an owned funding,
    /// or one tracked before recipients were recorded) is not refused by the
    /// owned path, as before: the wallet cannot tell the two apart, so which
    /// path resumes it is the host's call.
    #[tokio::test]
    async fn should_resume_a_lock_without_recipients_as_owned() {
        let (_manager, wallet, _persister, _recipients, mut row, signer) =
            external_payment_with_recorded_row().await;
        row.platform_address_recipients = None;
        restart_with_failed_submit(&wallet, &chain_locked(row.clone())).await;
        let resolved = wallet
            .platform()
            .asset_locks
            .resolve_funding_with_is_timeout_fallback(
                AssetLockFunding::FromExistingAssetLock {
                    out_point: row.out_point,
                    consume_invitation_voucher: false,
                },
                AssetLockFundingType::AssetLockAddressTopUp,
                0,
                None,
                &signer,
                None,
            )
            .await
            .expect("a lock without recipients resumes through the owned path");
        assert!(matches!(resolved, FundingResolution::Resolved(_)));
    }

    /// A resume to the recipients read from a row needs the row it claims to
    /// still record them. A row recreated at the outpoint by an owned funding
    /// records none: the old payees are refused there before anything is
    /// sent, while a caller naming its own payees for such a row (a legacy
    /// external payment) still resumes it.
    #[tokio::test]
    async fn should_refuse_old_payees_for_a_row_an_owned_funding_recreated() {
        let (_manager, wallet, _persister, recipients, mut row, signer) =
            external_payment_with_recorded_row().await;
        let old_payees = PlatformAddressRecipients::new(recipients).unwrap();
        row.platform_address_recipients = None;
        restart_with_failed_submit(&wallet, &chain_locked(row.clone())).await;
        let resume = || AssetLockFunding::FromExistingAssetLock {
            out_point: row.out_point,
            consume_invitation_voucher: false,
        };

        let Err(refused) = wallet
            .platform()
            .asset_locks
            .resolve_funding_to_recorded_recipients(
                resume(),
                AssetLockFundingType::AssetLockAddressTopUp,
                Some(AssetLockRecipient::PlatformAddresses(old_payees.clone())),
                &signer,
            )
            .await
        else {
            panic!("the replacement row does not record the old payees");
        };
        assert!(
            matches!(
                refused.dispatched_source(),
                PlatformWalletError::InvalidParameter(_)
            ),
            "{refused:?}"
        );
        assert_eq!(
            refused.payment_delivery(),
            PaymentDelivery::LockHeld(row.out_point),
            "the first check holds the resumable lock, as the claim's re-check does: {refused:?}"
        );
        let tracked = wallet.platform().asset_locks.list_tracked_locks().await;
        let lock = tracked
            .iter()
            .find(|lock| lock.out_point == row.out_point)
            .expect("a refused resume leaves the lock tracked");
        assert!(!lock.status.is_consumed(), "nothing was sent");

        let resolved = wallet
            .platform()
            .asset_locks
            .resolve_funding_with_is_timeout_fallback(
                resume(),
                AssetLockFundingType::AssetLockAddressTopUp,
                0,
                Some(AssetLockRecipient::PlatformAddresses(old_payees)),
                &signer,
                None,
            )
            .await
            .expect("a caller naming its own payees still resumes a row without recipients");
        assert!(matches!(resolved, FundingResolution::Resolved(_)));
    }

    /// The row a resume to recorded recipients claims is checked again: a row
    /// that still records the payees at the first read, then is recreated by
    /// an owned funding (recording none) before the claim, is refused at the
    /// claim, and nothing is sent from it.
    #[tokio::test]
    async fn should_refuse_old_payees_for_a_row_recreated_after_the_first_check() {
        let (_manager, wallet, _persister, recipients, row, signer) =
            external_payment_with_recorded_row().await;
        let payees = PlatformAddressRecipients::new(recipients).unwrap();
        restart_with_failed_submit(&wallet, &chain_locked(row.clone())).await;
        let wallet_manager = Arc::clone(wallet.wallet_manager());
        let wallet_id = wallet.wallet_id();
        let out_point = row.out_point;
        // Between the first check and the claim: the row is recreated at the
        // outpoint by an owned funding, which records no recipients.
        let recreate = move |seen: OutPoint| {
            assert_eq!(seen, out_point);
            let mut wm = wallet_manager
                .try_write()
                .expect("no manager lock is held between the two checks");
            wm.get_wallet_info_mut(&wallet_id)
                .unwrap()
                .tracked_asset_locks
                .get_mut(&out_point)
                .unwrap()
                .platform_address_recipients = None;
        };

        let Err(refused) = wallet
            .platform()
            .asset_locks
            .resolve_funding_checked(
                AssetLockFunding::FromExistingAssetLock {
                    out_point,
                    consume_invitation_voucher: false,
                },
                AssetLockFundingType::AssetLockAddressTopUp,
                0,
                Some(AssetLockRecipient::PlatformAddresses(payees)),
                true,
                &signer,
                None,
                recreate,
            )
            .await
        else {
            panic!("the claimed row no longer records the payees");
        };
        assert!(
            matches!(
                refused.dispatched_source(),
                PlatformWalletError::InvalidParameter(_)
            ),
            "{refused:?}"
        );
        assert_eq!(
            refused.payment_delivery(),
            PaymentDelivery::LockHeld(out_point),
            "{refused:?}"
        );
        let tracked = wallet.platform().asset_locks.list_tracked_locks().await;
        let lock = tracked
            .iter()
            .find(|lock| lock.out_point == out_point)
            .expect("a refused resume leaves the lock tracked");
        assert!(!lock.status.is_consumed(), "nothing was sent");
        assert_eq!(lock.platform_address_recipients, None);
    }

    /// The recipient-less resume pays only what a lock recorded: an untracked
    /// lock, one of another funding type, a consumed one and one that
    /// records no recipients are refused before anything is submitted.
    #[tokio::test]
    async fn should_refuse_to_resume_to_recorded_recipients_a_lock_that_records_none() {
        let (_manager, wallet, _persister, _recipients, row, signer) =
            external_payment_with_recorded_row().await;
        let resume = |out_point| {
            let wallet = Arc::clone(&wallet);
            let signer = signer.clone();
            async move {
                wallet
                    .platform()
                    .resume_platform_address_funding_to_recorded_recipients(
                        out_point,
                        &NullAddressSigner,
                        &signer,
                        None,
                    )
                    .await
                    .expect_err("the resume must be refused")
            }
        };

        let untracked = resume(row.out_point).await;
        assert!(
            matches!(untracked, PlatformWalletError::AssetLockNotTracked(o) if o == row.out_point),
            "{untracked:?}"
        );

        let mut owned = chain_locked(row.clone());
        owned.platform_address_recipients = None;
        restart_with_failed_submit(&wallet, &owned).await;
        let refused = resume(row.out_point).await;
        assert!(
            matches!(
                refused.dispatched_source(),
                PlatformWalletError::InvalidParameter(_)
            ),
            "{refused:?}"
        );
        // The lock still holds the payment's Core funds: named as held, so
        // the host resumes it to the payees it saved rather than funding
        // another.
        assert_eq!(
            refused.payment_delivery(),
            PaymentDelivery::LockHeld(row.out_point),
            "{refused:?}"
        );

        let mut other_kind = chain_locked(row.clone());
        other_kind.funding_type = AssetLockFundingType::IdentityTopUp;
        restart_with_failed_submit(&wallet, &other_kind).await;
        let refused = resume(row.out_point).await;
        assert!(
            matches!(
                refused,
                PlatformWalletError::AssetLockFundingMismatch { .. }
            ),
            "{refused:?}"
        );

        let mut consumed = row.clone();
        consumed.status = crate::AssetLockStatus::Consumed;
        restart_with_failed_submit(&wallet, &consumed).await;
        let refused = resume(row.out_point).await;
        assert!(
            matches!(refused, PlatformWalletError::AssetLockAlreadyConsumed(o) if o == row.out_point),
            "{refused:?}"
        );
    }

    /// The account a recipient-less resume credits is the one holding the
    /// recorded remainder address; a remainder no account holds is refused.
    #[tokio::test]
    async fn should_resolve_the_remainder_account_from_the_recorded_recipients() {
        let (_manager, wallet, _persister, recipients, row, _signer) =
            external_payment_with_recorded_row().await;
        let recorded = PlatformAddressRecipients::new(recipients).unwrap();
        assert_eq!(
            wallet
                .platform()
                .account_holding_remainder(&row.out_point, &recorded)
                .await
                .expect("the wallet holds its own remainder"),
            0
        );

        let foreign = PlatformAddressRecipients::new(BTreeMap::from([
            (p2pkh(0x77), Some(1_000_000)),
            (p2pkh(0x79), None),
        ]))
        .unwrap();
        let refused = wallet
            .platform()
            .account_holding_remainder(&row.out_point, &foreign)
            .await
            .expect_err("no account holds a foreign remainder");
        assert!(
            matches!(refused, PlatformWalletError::AddressNotFound(_)),
            "{refused:?}"
        );
    }

    /// A wallet over `persister` with Platform payment accounts 0 and 1,
    /// funded with 0.1 DASH, and its signer.
    async fn funded_two_account_wallet_over(
        persister: Arc<RecipientRecordingPersister>,
    ) -> (
        Arc<crate::PlatformWalletManager<RecipientRecordingPersister>>,
        Arc<crate::wallet::PlatformWallet>,
        crate::test_support::WalletSigner,
    ) {
        use key_wallet::mnemonic::Mnemonic;
        use key_wallet::wallet::initialization::{
            PlatformPaymentAccountSpec, WalletAccountCreationOptions,
        };
        use std::collections::BTreeSet;

        let sdk = Arc::new(
            dash_sdk::SdkBuilder::new_mock()
                .with_network(dashcore::Network::Testnet)
                .build()
                .expect("mock sdk"),
        );
        let manager = Arc::new(crate::PlatformWalletManager::new(
            sdk,
            persister,
            Arc::new(crate::test_support::NoopTestEventHandler)
                as Arc<dyn crate::events::PlatformEventHandler>,
        ));
        let seed = Mnemonic::from_phrase(crate::test_support::TEST_PLATFORM_WALLET_MNEMONIC)
            .expect("valid test mnemonic")
            .to_seed("");
        let platform_accounts = [0, 1]
            .into_iter()
            .map(|account| PlatformPaymentAccountSpec {
                account,
                key_class: 0,
            })
            .collect();
        let wallet = manager
            .create_wallet_from_seed_bytes(
                dashcore::Network::Testnet,
                &seed,
                WalletAccountCreationOptions::AllAccounts(
                    BTreeSet::from([0]),
                    BTreeSet::from([0]),
                    BTreeSet::from([0]),
                    BTreeSet::new(),
                    platform_accounts,
                ),
                Some(0),
            )
            .await
            .expect("create test wallet");
        let signer =
            fund_test_platform_wallet(wallet.wallet_manager(), &wallet.wallet_id(), 10_000_000)
                .await;
        (manager, wallet, signer)
    }

    /// A resume of a tracked external payment that names another valid
    /// account than the one holding its remainder is refused before anything
    /// is submitted, keeping the account diagnostic, and names the lock as
    /// held: it still holds the payment's Core funds, so the host resumes it
    /// rather than funding another. Through both public resume paths that
    /// take an account, and the recorded-recipient resume of a lock whose
    /// remainder no account holds.
    #[tokio::test]
    async fn should_hold_the_lock_when_a_resume_names_the_wrong_account() {
        let persister = Arc::new(RecipientRecordingPersister::new(external_payment_backend()));
        let (_manager, wallet, signer) = funded_two_account_wallet_over(persister.clone()).await;
        let (recipients, row) = record_external_payment(&wallet, &persister, &signer).await;
        restart_with_failed_submit(&wallet, &chain_locked(row.clone())).await;
        let resume = || AssetLockFunding::FromExistingAssetLock {
            out_point: row.out_point,
            consume_invitation_voucher: false,
        };
        let assert_held = |refused: &PlatformWalletError| {
            assert!(
                matches!(
                    refused.dispatched_source(),
                    PlatformWalletError::AddressNotFound(_)
                ),
                "{refused:?}"
            );
            assert_eq!(
                refused.payment_delivery(),
                PaymentDelivery::LockHeld(row.out_point),
                "{refused:?}"
            );
        };

        let refused = wallet
            .platform()
            .fund_from_asset_lock_external(
                resume(),
                1,
                recipients.clone(),
                &NullAddressSigner,
                &signer,
                None,
                None,
            )
            .await
            .expect_err("the remainder is not in account 1");
        assert_held(&refused);

        let mut owned = recipients.clone();
        owned.retain(|_, amount| amount.is_none());
        let refused = wallet
            .platform()
            .fund_from_asset_lock(
                resume(),
                1,
                owned,
                vec![],
                &NullAddressSigner,
                &signer,
                None,
                None,
            )
            .await
            .expect_err("the remainder is not in account 1");
        assert_held(&refused);

        let mut foreign = chain_locked(row.clone());
        foreign.platform_address_recipients = Some(
            PlatformAddressRecipients::new(BTreeMap::from([
                (p2pkh(0x77), Some(1_000_000)),
                (p2pkh(0x79), None),
            ]))
            .unwrap(),
        );
        restart_with_failed_submit(&wallet, &foreign).await;
        let refused = wallet
            .platform()
            .resume_platform_address_funding_to_recorded_recipients(
                row.out_point,
                &NullAddressSigner,
                &signer,
                None,
            )
            .await
            .expect_err("no account holds the recorded remainder");
        assert_held(&refused);

        let tracked = wallet.platform().asset_locks.list_tracked_locks().await;
        let lock = tracked
            .iter()
            .find(|lock| lock.out_point == row.out_point)
            .expect("a refused resume leaves the lock tracked");
        assert!(!lock.status.is_consumed(), "nothing was sent");
    }

    /// A refusal before submission names the lock only when a resume can
    /// take it on: a consumed one is `MaybeSent` with no lock named, and an
    /// untracked outpoint keeps the refusal's own class.
    #[tokio::test]
    async fn should_name_no_lock_for_a_resume_refused_on_a_lock_no_resume_takes() {
        let (_manager, wallet, _persister, recipients, row, signer) =
            external_payment_with_recorded_row().await;
        let resume_to_account = |account| {
            let wallet = Arc::clone(&wallet);
            let signer = signer.clone();
            let recipients = recipients.clone();
            async move {
                wallet
                    .platform()
                    .fund_from_asset_lock_external(
                        AssetLockFunding::FromExistingAssetLock {
                            out_point: row.out_point,
                            consume_invitation_voucher: false,
                        },
                        account,
                        recipients,
                        &NullAddressSigner,
                        &signer,
                        None,
                        None,
                    )
                    .await
                    .expect_err("account 7 does not exist")
            }
        };

        let untracked = resume_to_account(7).await;
        assert_eq!(
            untracked.payment_delivery(),
            untracked.dispatched_source().payment_delivery(),
            "an untracked outpoint keeps the refusal's own class: {untracked:?}"
        );

        let mut consumed = row.clone();
        consumed.status = crate::AssetLockStatus::Consumed;
        restart_with_failed_submit(&wallet, &consumed).await;
        let refused = resume_to_account(7).await;
        assert_eq!(
            refused.payment_delivery(),
            PaymentDelivery::MaybeSent,
            "{refused:?}"
        );
    }

    /// A resumed external payment is submitted only on a backend that can
    /// write the lock's row: one that reads the recipients back but drops the
    /// row's writes would report the paid lock pending after a restart. The
    /// refusal comes before anything is submitted, names what is missing and
    /// holds the lock; the lock stays tracked and unconsumed.
    #[tokio::test]
    async fn should_refuse_to_resume_an_external_payment_on_a_backend_without_a_row_writer() {
        let (_manager, wallet, _persister, recipients, row, signer) =
            external_payment_with_recorded_row_over(
                crate::changeset::PersistenceCapabilities::EXTERNAL_PLATFORM_ADDRESS_FUNDING,
            )
            .await;
        restart_with_failed_submit(&wallet, &chain_locked(row.clone())).await;
        let assert_refused = |refused: &PlatformWalletError| {
            assert!(
                matches!(refused.dispatched_source(), PlatformWalletError::Persistence(message)
                    if message.contains("tracked_asset_locks")),
                "{refused:?}"
            );
            assert_eq!(
                refused.payment_delivery(),
                PaymentDelivery::LockHeld(row.out_point),
                "{refused:?}"
            );
        };

        let refused = wallet
            .platform()
            .resume_platform_address_funding_to_recorded_recipients(
                row.out_point,
                &NullAddressSigner,
                &signer,
                None,
            )
            .await
            .expect_err("the backend cannot write the row");
        assert_refused(&refused);

        let refused = wallet
            .platform()
            .fund_from_asset_lock_external(
                AssetLockFunding::FromExistingAssetLock {
                    out_point: row.out_point,
                    consume_invitation_voucher: false,
                },
                0,
                recipients,
                &NullAddressSigner,
                &signer,
                None,
                None,
            )
            .await
            .expect_err("the backend cannot write the row");
        assert_refused(&refused);

        let tracked = wallet.platform().asset_locks.list_tracked_locks().await;
        let lock = tracked
            .iter()
            .find(|lock| lock.out_point == row.out_point)
            .expect("a refused resume leaves the lock tracked");
        assert!(!lock.status.is_consumed(), "nothing was sent");
    }
}
