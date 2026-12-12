//! Orchestrated platform-address funding from a Core asset lock.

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
        validate_recipient_addresses(self, platform_account_index, &addresses, ownership)
            .await
            .map_err(|error| match &funding {
                AssetLockFunding::FromExistingAssetLock { .. } => error.after_dispatch(),
                _ => error,
            })?;

        self.asset_locks
            .refuse_uncreditable_addresses_before_funding(
                &funding,
                StateTransitionType::AddressFundingFromAssetLock,
                addresses.keys(),
            )
            .await?;

        let fee_strategy = remainder_fee_strategy(&addresses)?;

        let funding = enforce_asset_lock_amount_covers_address_funding_floor(
            funding,
            addresses.len(),
            self.sdk.version(),
        )?;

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

        let proof_out_point = out_point_from_proof(&proof);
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

        validate_address_infos_complete(&addresses, &address_infos)
            .map_err(PlatformWalletError::after_dispatch)?;

        let (cs, persisted) = self
            .reconcile_address_infos_with_persistence(
                &address_infos,
                proof_height,
                "fund from asset lock",
            )
            .await;

        if let Some(out_point) = tracked_out_point {
            if !persisted {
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

fn remainder_fee_strategy(
    addresses: &BTreeMap<PlatformAddress, Option<Credits>>,
) -> Result<AddressFundsFeeStrategy, PlatformWalletError> {
    let index = addresses
        .values()
        .position(|amount| amount.is_none())
        .ok_or_else(|| {
            PlatformWalletError::AddressOperation(
                "fund_from_asset_lock requires exactly one remainder (None-amount) recipient to absorb the fee, found none"
                    .to_string(),
            )
        })?;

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

fn ceil_credits_to_duffs(credits: Credits) -> u64 {
    credits / CREDITS_PER_DUFF + u64::from(!credits.is_multiple_of(CREDITS_PER_DUFF))
}

async fn validate_recipient_addresses(
    wallet: &PlatformAddressWallet,
    platform_account_index: u32,
    addresses: &BTreeMap<PlatformAddress, Option<Credits>>,
    ownership: RecipientOwnership,
) -> Result<(), PlatformWalletError> {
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

fn funds_address_type(address: &PlatformAddress) -> bool {
    match address {
        PlatformAddress::P2pkh(_) | PlatformAddress::P2pqkh(_) => true,
        PlatformAddress::P2sh(_) | PlatformAddress::P2pqsh(_) => false,
    }
}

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
