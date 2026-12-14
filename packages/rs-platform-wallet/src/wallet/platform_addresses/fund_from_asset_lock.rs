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
//!    address must belong to the supplied platform-payment account, and
//!    be one Platform may credit (of a type the network's version has, and
//!    accepted by dpp's `validate_credited_address_types`: at the SDK's
//!    protocol version and, when the call may put a Core lock on the network
//!    and the network's version can decide the answer, at the version a
//!    verified answer obtained for the call shows), all before any Core funds
//!    are locked.
//! 2. **Resolve funding** — delegate to the shared
//!    [`AssetLockManager::resolve_funding_with_authority`].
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

use crate::wallet::asset_lock::orchestration::{
    out_point_from_proof, AssetLockFunding, ExistingLockAuthority, FundingResolution,
    ResolvedFunding,
};
use crate::wallet::asset_lock::AssetLockBuiltObserver;
use crate::wallet::PlatformAddressWallet;
use crate::{PlatformAddressChangeSet, PlatformWalletError};
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::top_up_address::TopUpAddress;
use dash_sdk::query_types::AddressInfos;
use dashcore::OutPoint;
use dpp::address_funds::fee_strategy::AddressFundsFeeStrategyStep;
use dpp::address_funds::{AddressFundsFeeStrategy, PlatformAddress};
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::state_transition::address_funding_from_asset_lock_transition::calculate_address_funding_from_asset_lock_min_required_fee;
use dpp::state_transition::StateTransitionType;
use dpp::version::PlatformVersion;
use key_wallet::bip32::ChildIndex;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::PlatformP2PKHAddress;
use std::collections::BTreeMap;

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
    ///   is consumed in full, so a remainder bucket is mandatory). Each
    ///   must be an address Platform may credit: of a type the network's
    ///   protocol version has, and accepted by dpp's
    ///   `validate_credited_address_types` (from protocol version 16 not a
    ///   P2PKH or a P2SH address). A request crediting another is refused
    ///   before any funding is resolved, with the consensus error Platform
    ///   gives, as [`PlatformWalletError::Sdk`]: wrapped in
    ///   [`PlatformWalletError::RefusedBeforeDispatch`] (`NotSent`) for a
    ///   fresh lock, never `NotSent` for a resume, which an earlier attempt
    ///   may have sent. The rule is asked at the SDK's version, and, when
    ///   the call may put a Core lock on the network (a fresh lock, or a
    ///   resume of one still `Built` or `Broadcast`) and the network's
    ///   version can decide the answer (any address of a type this build
    ///   has: a P2PKH or P2SH address is refused from 16, a post-quantum one
    ///   exists only from 16), both are asked at the version a verified
    ///   answer obtained for this call shows the network runs, whatever the
    ///   SDK's own version, at the cost of one proved query. When that query
    ///   fails the request is refused as well, with the SDK's error as
    ///   [`PlatformWalletError::Sdk`], classed the same way.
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
            on_asset_lock_built,
            ExistingLockAuthority::RoleMatch,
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
    /// | explicit-amount outputs (`Some(credits)`) | must belong to `platform_account_index` | **any valid P2PKH or P2PQKH address** |
    /// | remainder output (`None`) | must belong to `platform_account_index` | must belong to `platform_account_index` |
    /// | address type | P2PKH or P2PQKH | P2PKH or P2PQKH |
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
            on_asset_lock_built,
            ExistingLockAuthority::RoleMatch,
        )
        .await
    }

    /// Fund this wallet's platform addresses from the remaining credit
    /// value of a tracked `AssetLockShieldedAddressTopUp` lock.
    ///
    /// Platform can refuse a shield transfer after charging a penalty,
    /// leaving the lock with a remaining credit value. Drive records that
    /// value against the outpoint alone, with no funding type, so an
    /// `AddressFundingFromAssetLockTransition` signed by the same
    /// credit-output key spends it.
    ///
    /// | tracked funding type | `fund_from_asset_lock` resume | `fund_from_shielded_remainder_asset_lock` |
    /// |---|---|---|
    /// | `AssetLockShieldedAddressTopUp` | refused (`AssetLockFundingMismatch`) | **accepted** |
    /// | `AssetLockAddressTopUp` | accepted | accepted |
    /// | any other (including `IdentityInvitation`) | refused | refused |
    ///
    /// A consumed lock (`Consumed` or `DrainCompleted`) is refused with
    /// `AssetLockAlreadyConsumed`. A lock that belongs to a wallet drain (it
    /// carries an operation id) is refused with `AssetLockFundingMismatch`:
    /// only the drain's own flow settles it. So is a lock this wallet did
    /// not build itself (its row records no shielded recipient: one
    /// reconstructed from the chain, or built before recipients were
    /// recorded or on a backend that cannot record them): the operation id
    /// lives only in the wallet that built the lock, so such a row cannot
    /// show it is no drain's. Any other shielded lock
    /// qualifies, including one never submitted to Platform (a `Built` lock
    /// is broadcast by the resume); spending it here moves its value to
    /// transparent addresses and gives up the shielding. The wallet cannot see Drive's remaining
    /// value, so a lock whose remaining value is below the address-funding
    /// fee is refused by Platform rather than locally. No local amount is
    /// checked against the L1 output value; Platform spends the lock's
    /// stored remaining value, and the `None` remainder bucket receives it
    /// after fees and any explicit outputs. On success the tracked lock is
    /// consumed exactly as on the generic path.
    ///
    /// The recipient rules are those of
    /// [`PlatformAddressWallet::fund_from_asset_lock`], the check of what
    /// Platform may credit included. Every refusal is classed as that
    /// method's resume of a tracked lock is: a lock this wallet does not
    /// track, or tracks for another role, is refused at the resume's entry
    /// with its own class (this call dispatched nothing for it), and no
    /// other refusal is `NotSent`, as an earlier attempt may have sent the
    /// lock.
    ///
    /// See [`PlatformAddressWallet::fund_from_asset_lock`] for the
    /// argument-by-argument reference, the latency budget and the
    /// cancellation contract — all of which apply verbatim.
    pub async fn fund_from_shielded_remainder_asset_lock<S, AS>(
        &self,
        out_point: OutPoint,
        platform_account_index: u32,
        addresses: BTreeMap<PlatformAddress, Option<Credits>>,
        address_signer: &S,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<PlatformAddressChangeSet, PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        self.fund_from_asset_lock_inner(
            AssetLockFunding::FromExistingAssetLock {
                out_point,
                consume_invitation_voucher: false,
            },
            platform_account_index,
            addresses,
            address_signer,
            asset_lock_signer,
            settings,
            RecipientOwnership::AllOwned,
            None,
            ExistingLockAuthority::ShieldedRemainderToAddresses,
        )
        .await
    }

    /// Shared body behind [`PlatformAddressWallet::fund_from_asset_lock`],
    /// [`PlatformAddressWallet::fund_from_asset_lock_external`] and
    /// [`PlatformAddressWallet::fund_from_shielded_remainder_asset_lock`].
    ///
    /// `ownership` is the only recipient-side divergence between the
    /// public entry points; everything from Step 2 onward is identical,
    /// because nothing downstream of the pre-flight is
    /// ownership-sensitive (the proof carries every output regardless of
    /// who owns it, and reconciliation resolves whichever subset happens
    /// to be ours). `authority` only widens which tracked lock roles the
    /// `FromExistingAssetLock` resume accepts; see
    /// [`PlatformAddressWallet::fund_from_shielded_remainder_asset_lock`].
    ///
    /// Resuming is expressed as `AssetLockFunding::FromExistingAssetLock`,
    /// a value of the `funding` parameter, so the two generic entry points
    /// cover fresh-build and resume alike. (The FFI layer does expose
    /// distinct resume symbols, because a C ABI cannot take a Rust enum.)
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
        on_asset_lock_built: Option<&AssetLockBuiltObserver<'_>>,
        authority: ExistingLockAuthority,
    ) -> Result<PlatformAddressChangeSet, PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        // Step 1: pre-flight. Failing fast here avoids broadcasting
        // an unfundable asset-lock tx.
        //
        // A resumed lock may have been sent or used by an earlier attempt,
        // so a refusal of its recipients is never `NotSent`; a fresh lock's
        // keeps its own class, as before.
        validate_recipient_addresses(self, platform_account_index, &addresses, ownership)
            .await
            .map_err(|error| match &funding {
                AssetLockFunding::FromExistingAssetLock { .. } => error.after_dispatch(),
                _ => error,
            })?;

        // Step 1a: every recipient is an output of the transition, so each
        // must be an address Platform may credit at the network's version:
        // of a type that version has (the post-quantum types from 16) and one
        // dpp's rule accepts (from 16 no P2PKH or P2SH address). Checked
        // before any funding is resolved, at the SDK's version and, when this
        // call may put a Core lock on the network (a fresh lock, or a resume
        // of one still `Built` or `Broadcast`) and the network's version can
        // decide the answer, at the version a verified answer obtained now
        // shows: Platform's own checks run only after the asset lock is
        // broadcast, when its coins are already locked. Before the floor
        // below, which an unpinned SDK then prices at the version it learned.
        self.asset_locks
            .refuse_uncreditable_addresses_before_funding(
                &funding,
                StateTransitionType::AddressFundingFromAssetLock,
                addresses.keys(),
            )
            .await?;

        // Step 1b: derive the fee strategy from the recipient map. This
        // is deliberately NOT a caller-supplied value — see
        // `remainder_fee_strategy` for why a positional index cannot be
        // computed correctly outside this layer.
        let fee_strategy = remainder_fee_strategy(&addresses)?;

        // Step 1c: a fresh L1 asset lock is single-use and
        // non-refundable. Reject or floor it before build/broadcast if
        // it cannot satisfy DPP's static admission fee for this
        // address-funding transition shape.
        let funding = enforce_asset_lock_amount_covers_address_funding_floor(
            funding,
            addresses.len(),
            self.sdk.version(),
        )?;

        // Step 2: resolve funding. `AssetLockAddressTopUp` selects the
        // BIP44 funding family for the Core asset-lock tx. The
        // `destination_index = 0` argument is unused by this funding
        // type (the resolver only consults it for `IdentityTopUp`),
        // so any value is fine.
        let ResolvedFunding {
            proof,
            path,
            tracked_out_point,
        } = match self
            .asset_locks
            .resolve_funding_with_authority(
                funding,
                AssetLockFundingType::AssetLockAddressTopUp,
                /* destination_index */ 0,
                None,
                authority,
                asset_lock_signer,
                on_asset_lock_built,
                |_| {},
            )
            .await?
        {
            FundingResolution::Resolved(rf) => rf,
            FundingResolution::IsTimeout { out_point } => {
                tracing::warn!(
                    "IS-lock did not propagate within 300s for funded platform-address top-up \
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
        // false when the in-memory balances were updated but the durable
        // write failed — the case where a Consumed lock would pair with
        // stale rows and under-budget the next spend after a restart —
        // and when the wallet is no longer the one registered under its
        // id, in which case nothing was applied or stored at all.
        let (cs, persisted) = self
            .reconcile_address_infos_with_persistence(
                &address_infos,
                proof_height,
                "fund from asset lock",
            )
            .await;

        if let Some(out_point) = tracked_out_point {
            if !persisted {
                // The proof-attested balances did not reach disk, so this
                // call does not mark the lock Consumed. Two cases.
                //
                // The balances were applied in memory and the store
                // failed: the lock stays in the Resumable Funding list,
                // and a user Resume gets Platform's deterministic "lock
                // already consumed" rejection — the same benign recovery
                // path as a failed consume below — while the next
                // platform-address sync repairs the stale rows. No sync
                // covers a `P2pqkh` recipient yet: its row is repaired
                // when the host asks for it (`refresh_p2pqkh_addresses`),
                // which this path does not do by itself, since that names
                // the address to a node. Consuming here would strand the
                // lock as Consumed over durable balances that
                // under-report the credit.
                //
                // The wallet was removed while the funding was on its way
                // and nothing was applied: there is no list to resume
                // from. A removed wallet shows no tracked lock, a Resume
                // needs a registered wallet that tracks the outpoint, and
                // the host may have deleted the stored row with the
                // wallet. Not marking the lock Consumed is all this call
                // does. A re-registered wallet can track the outpoint
                // again by loading a saved row or recovering it from Core
                // history. That allows a Resume attempt; it does not make
                // an already-consumed lock spendable again.
                tracing::error!(
                    outpoint = %out_point,
                    "skipping consume_asset_lock: the reconciled balance changeset \
                     was not durably stored; the lock is not marked Consumed \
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
    /// Explicit-amount (`Some(credits)`) outputs may be any valid P2PKH or
    /// P2PQKH address, including addresses this wallet knows nothing about.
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
/// `PlatformAddress`'s derived `Ord` (the address types in the order
/// the enum declares them, then the hash bytes ascending within a
/// type). See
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

fn enforce_asset_lock_amount_covers_address_funding_floor(
    funding: AssetLockFunding,
    output_count: usize,
    platform_version: &PlatformVersion,
) -> Result<AssetLockFunding, PlatformWalletError> {
    let required = minimum_address_funding_asset_lock_duffs(output_count, platform_version);

    match funding {
        AssetLockFunding::FromWalletBalance {
            amount_duffs,
            account_index,
            max_fee_duffs,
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
                max_fee_duffs,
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

/// Minimum L1 asset-lock value that can pass DPP's count-based
/// `AddressFundingFromAssetLock` admission-floor fee check.
pub(crate) fn minimum_address_funding_asset_lock_duffs(
    output_count: usize,
    platform_version: &PlatformVersion,
) -> u64 {
    ceil_credits_to_duffs(calculate_address_funding_from_asset_lock_min_required_fee(
        ADDRESS_FUNDING_FROM_ASSET_LOCK_INPUT_COUNT,
        output_count,
        platform_version,
    ))
}

fn ceil_credits_to_duffs(credits: Credits) -> u64 {
    credits / CREDITS_PER_DUFF + u64::from(!credits.is_multiple_of(CREDITS_PER_DUFF))
}

/// Pre-flight check for the recipient address map:
/// - Non-empty
/// - Exactly one `None`-amount entry (the remainder recipient)
/// - All addresses are P2PKH or P2PQKH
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
    let account = ChildIndex::new(platform_account_index)
        .ok()
        .and_then(|index| {
            info.core_wallet
                .platform_payment_managed_account_at_index(index)
        })
        .ok_or_else(|| {
            PlatformWalletError::AddressSync(format!(
                "No platform payment account at index {}",
                platform_account_index
            ))
        })?;

    // A P2PKH address is the account's when its pool holds it; a P2PQKH one
    // when the wallet's book holds it under this account. Read after the
    // last `.await`: the book's guard is not held across one.
    let p2pqkh_book = wallet.p2pqkh_book();
    validate_recipient_map(
        addresses,
        ownership,
        platform_account_index,
        |address| match address {
            PlatformAddress::P2pkh(hash) => {
                account.contains_platform_address(&PlatformP2PKHAddress::new(*hash))
            }
            PlatformAddress::P2pqkh(hash) => p2pqkh_book
                .slot_of(hash)
                .is_some_and(|slot| slot.branch.account_index == platform_account_index),
            PlatformAddress::P2sh(_) | PlatformAddress::P2pqsh(_) => false,
        },
    )
}

/// Ownership-independent half of the pre-flight: cardinality and
/// address-type rules that hold for every funding mode.
///
/// A recipient is a single-key address: P2PKH, or the post-quantum P2PQKH
/// that replaces it as a receiver from protocol version 16. Which of the
/// two Platform credits at the network's version is not decided here but
/// by `refuse_uncreditable_addresses_before_funding`.
///
/// The script and key-set types, P2SH and P2PQSH, stay rejected for ALL
/// recipients, including pure third-party payees under
/// [`RecipientOwnership::ExternalExplicitOutputs`]: the wallet owns no
/// address of either, and relaxing that for recipient-only outputs is a
/// deliberate follow-up.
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
        if !funds_address_type(addr) {
            return Err(PlatformWalletError::AddressOperation(
                "Only P2PKH and P2PQKH addresses are supported".to_string(),
            ));
        }
    }

    Ok(())
}

/// Whether this flow may credit an address of `address`'s type: the type rule
/// [`validate_recipient_shape`] holds every recipient to, P2PKH or P2PQKH.
fn funds_address_type(address: &PlatformAddress) -> bool {
    match address {
        PlatformAddress::P2pkh(_) | PlatformAddress::P2pqkh(_) => true,
        PlatformAddress::P2sh(_) | PlatformAddress::P2pqsh(_) => false,
    }
}

/// Pure recipient-map pre-flight, generic over the ownership oracle so
/// it can be unit-tested without standing up a `PlatformAddressWallet`.
///
/// `is_owned` answers "is this address a member of
/// `platform_account_index`?"; in production it is
/// `ManagedPlatformAccount::contains_platform_address` for a P2PKH address
/// and the wallet's `P2pqkh` address book for a P2PQKH one.
fn validate_recipient_map<F>(
    addresses: &BTreeMap<PlatformAddress, Option<Credits>>,
    ownership: RecipientOwnership,
    platform_account_index: u32,
    is_owned: F,
) -> Result<(), PlatformWalletError>
where
    F: Fn(&PlatformAddress) -> bool,
{
    validate_recipient_shape(addresses)?;

    for (addr, amount) in addresses {
        // `None` == the remainder/change bucket. It must be ours in
        // BOTH modes: the asset lock is consumed in full, so this
        // output receives everything left over after the explicit
        // outputs and the fee.
        let is_remainder = amount.is_none();
        let must_be_owned = is_remainder || ownership == RecipientOwnership::AllOwned;
        if must_be_owned && !is_owned(addr) {
            return Err(PlatformWalletError::AddressNotFound(if is_remainder {
                format!(
                    "Remainder (change) address {} does not belong to platform account index {}; \
                     the remainder output absorbs the asset lock's leftover value and must be \
                     owned by the sender",
                    addr, platform_account_index
                )
            } else {
                format!(
                    "Address {} does not belong to platform account index {}",
                    addr, platform_account_index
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
mod tests;
