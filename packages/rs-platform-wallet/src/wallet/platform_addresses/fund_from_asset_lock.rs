//! Orchestrated platform-address funding from a Core asset lock.

use crate::wallet::asset_lock::orchestration::{
    out_point_from_proof, AssetLockFunding, ExistingLockAuthority, FundingResolution,
    ResolvedFunding,
};
use crate::wallet::asset_lock::AssetLockBuiltObserver;
use crate::wallet::{PlatformAddressWallet, PlatformWallet};
use crate::WalletResult;
use crate::{PlatformAddressChangeSet, PlatformWalletError};
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::top_up_address::TopUpAddress;
use dash_sdk::query_types::AddressInfos;
use dashcore::OutPoint;
use dpp::address_funds::fee_strategy::AddressFundsFeeStrategyStep;
use dpp::address_funds::{AddressFundsFeeStrategy, AddressWitness, PlatformAddress};
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::fee::archive_fee::{archive_fee, ArchiveBytes};
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::identity::KeyType;
use dpp::prelude::{AddressNonce, AssetLockProof, UserFeeIncrease};
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::address_funding_from_asset_lock_transition::calculate_address_funding_from_asset_lock_min_required_fee;
use dpp::state_transition::address_funding_from_asset_lock_transition::v0::AddressFundingFromAssetLockTransitionV0;
use dpp::state_transition::{StateTransition, StateTransitionType};
use dpp::util::witness_signature::SignatureScheme;
use dpp::version::PlatformVersion;
use key_wallet::bip32::ChildIndex;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::PlatformP2PKHAddress;
use std::collections::BTreeMap;

const ADDRESS_FUNDING_FROM_ASSET_LOCK_INPUT_COUNT: usize = 0;

impl PlatformAddressWallet {
    /// Fund this wallet's Platform addresses from a new or tracked Core asset lock.
    ///
    /// `FromWalletBalance` builds and broadcasts a lock from Core UTXOs. The optional
    /// [`AssetLockBuiltObserver`] sees its outpoint before persistence or broadcast.
    /// `FromExistingAssetLock` resumes a tracked outpoint without calling the observer. Both paths
    /// acquire a proof, submit and consume the lock on success.
    ///
    /// All outputs must be P2PKH or P2PQKH addresses belonging to `platform_account_index`. Specify
    /// amounts in credits, leaving exactly one `None` to receive the remainder after fees. The
    /// wallet derives the fee index from consensus map order. `_fee_strategy` is ignored for
    /// compatibility; `vec![]` is fine. To pay someone else use
    /// [`Self::fund_from_asset_lock_external`].
    ///
    /// `asset_lock_signer` derives and signs for the credit output without exposing the private key
    /// to the wallet. `address_signer` covers additional Platform inputs (currently none).
    /// Submission starts at `settings.user_fee_increase` and bumps it on consensus error 10506 to
    /// avoid reusing a rejected transaction hash.
    ///
    /// The wallet checks address types at the SDK version. When a new lock or a `Built` or
    /// `Broadcast` resume could send on Core, it also obtains a proved network version for
    /// version-dependent addresses. From version 16, P2PKH and P2SH credits are refused;
    /// post-quantum addresses require at least 16. An invalid type or failed version query returns
    /// [`PlatformWalletError::Sdk`] before funding.
    ///
    /// For a fresh lock, a preflight refusal is `NotSent` via
    /// [`PlatformWalletError::RefusedBeforeDispatch`]. A resume may already have sent the lock and
    /// does not get that guarantee. Inspect [`PlatformWalletError::dispatched_source`] for
    /// diagnostics, the outer error for delivery and retry.
    ///
    /// # Latency budget
    ///
    /// Run off the UI thread and let the call finish. The resolver prefers InstantSend for 300
    /// seconds; ChainLock fallback can wait indefinitely, until the manager cancels its finality
    /// waits ([`PlatformWalletError::FinalityCancelled`]). Each submission has a 210-second
    /// ChainLock-height retry budget. Rejection of an InstantSend proof can trigger a second
    /// submission with a ChainLock proof.
    ///
    /// # Cancellation
    ///
    /// This operation is **not cancellation-safe**. Dropping the future loses fee bumps but does
    /// not cancel a submitted transition. The tracked lock retains its last observed status. Resume
    /// that outpoint rather than building a replacement.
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
    ) -> WalletResult<PlatformAddressChangeSet>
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

    /// Pay external recipients from an asset lock, keeping change in this wallet.
    ///
    /// Unlike [`Self::fund_from_asset_lock`], explicit amounts (`Some(credits)`) can go to any
    /// P2PKH or P2PQKH address accepted at the network version. Verify those recipients: a typo can
    /// irreversibly pay a stranger. The single `None` must belong to `platform_account_index`; it
    /// receives the entire remainder after fees. Only owned outputs update wallet balances.
    ///
    /// The same signing and submission rules apply, as does the ChainLock wait, bounded only by the
    /// manager's cancellation, and the rules for cancelling the call. Both
    /// methods derive the fee strategy from the remainder; this one takes no legacy strategy
    /// argument.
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
    ) -> WalletResult<PlatformAddressChangeSet>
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
    /// Platform can refuse a shield transfer after charging a penalty, leaving the lock with a
    /// remaining credit value. Drive records that value against the outpoint alone, with no funding
    /// type, so an `AddressFundingFromAssetLockTransition` signed by the same credit-output key
    /// spends it.
    ///
    /// | tracked funding type | `fund_from_asset_lock` resume | `fund_from_shielded_remainder_asset_lock` |
    /// |---|---|---|
    /// | `AssetLockShieldedAddressTopUp` | refused (`AssetLockFundingMismatch`) | **accepted** |
    /// | `AssetLockAddressTopUp` | accepted | accepted |
    /// | any other (including `IdentityInvitation`) | refused | refused |
    ///
    /// A consumed lock (`Consumed` or `DrainCompleted`) is refused with `AssetLockAlreadyConsumed`.
    /// A lock that belongs to a wallet drain (it carries an operation id) is refused with
    /// `AssetLockFundingMismatch`: only the drain's own flow settles it. So is a lock this wallet
    /// did not build itself (its row records no shielded recipient: one reconstructed from the
    /// chain, or built before recipients were recorded or on a backend that cannot record them):
    /// the operation id lives only in the wallet that built the lock, so such a row cannot show it
    /// is no drain's. Any other shielded lock qualifies, including one never submitted to Platform
    /// (a `Built` lock is broadcast by the resume); spending it here moves its value to transparent
    /// addresses and gives up the shielding. The wallet cannot see Drive's remaining value, so a
    /// lock whose remaining value is below the address-funding fee is refused by Platform rather
    /// than locally. No local amount is checked against the L1 output value; Platform spends the
    /// lock's stored remaining value, and the `None` remainder bucket receives it after fees and
    /// any explicit outputs. On success the tracked lock is consumed exactly as on the generic
    /// path.
    ///
    /// The recipient rules are those of [`PlatformAddressWallet::fund_from_asset_lock`], the check
    /// of what Platform may credit included. Every refusal is classed as that method's resume of a
    /// tracked lock is: a lock this wallet does not track, or tracks for another role, is refused
    /// at the resume's entry with its own class (this call dispatched nothing for it), and no other
    /// refusal is `NotSent`, as an earlier attempt may have sent the lock.
    ///
    /// See [`PlatformAddressWallet::fund_from_asset_lock`] for the argument-by-argument reference,
    /// the latency budget and the cancellation contract — all of which apply verbatim.
    pub async fn fund_from_shielded_remainder_asset_lock<S, AS>(
        &self,
        out_point: OutPoint,
        platform_account_index: u32,
        addresses: BTreeMap<PlatformAddress, Option<Credits>>,
        address_signer: &S,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
    ) -> WalletResult<PlatformAddressChangeSet>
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
    ) -> WalletResult<PlatformAddressChangeSet>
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
            &addresses,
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
                // A large InstantSend proof can eat into the explicit outputs.
                // Switch before submission so a paid refusal cannot consume funds.
                let proof = if needs_compact_funding_proof(&proof, &addresses, self.sdk.version())?
                {
                    self.asset_locks
                        .upgrade_to_persisted_chain_lock_proof(&proof_out_point, None)
                        .await?
                } else {
                    proof
                };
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
            // Platform accepted the top-up. A local write failure must not suggest the caller
            // can safely send another payment.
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
    /// Every recipient — explicit-amount outputs and the remainder alike — must be a member of the
    /// platform-payment account. This is the legacy "fund my own addresses" behaviour.
    AllOwned,
    /// Explicit-amount (`Some(credits)`) outputs may be any valid P2PKH or P2PQKH address,
    /// including addresses this wallet knows nothing about. The single remainder (`None`) output
    /// must still be owned, because it is the change.
    ExternalExplicitOutputs,
}

fn remainder_fee_strategy(
    addresses: &BTreeMap<PlatformAddress, Option<Credits>>,
) -> WalletResult<AddressFundsFeeStrategy> {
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

fn needs_compact_funding_proof(
    proof: &AssetLockProof,
    outputs: &BTreeMap<PlatformAddress, Option<Credits>>,
    platform_version: &PlatformVersion,
) -> WalletResult<bool> {
    let AssetLockProof::Instant(instant) = proof else {
        return Ok(false);
    };
    if platform_version.dpp.methods.archive_fee.is_none() {
        return Ok(false);
    }
    let available = instant
        .output()
        .ok_or_else(|| {
            PlatformWalletError::AddressOperation("missing asset lock credit output".into())
        })?
        .value;
    let fee = address_funding_fee(proof, outputs, 0, platform_version)?;
    if available >= required_lock_duffs(outputs, fee)? {
        return Ok(false);
    }
    // Waiting only helps if the compact proof brings the lock within budget.
    let compact = address_funding_fee(
        &PlatformWallet::fallback_proof(),
        outputs,
        0,
        platform_version,
    )?;
    Ok(available >= required_lock_duffs(outputs, compact)?)
}

fn required_lock_duffs(
    outputs: &BTreeMap<PlatformAddress, Option<Credits>>,
    fee: Credits,
) -> WalletResult<u64> {
    super::checked_sum_credits(outputs.values().flatten().copied().chain([fee]))
        .map(ceil_credits_to_duffs)
}

fn enforce_asset_lock_amount_covers_address_funding_floor(
    funding: AssetLockFunding,
    outputs: &BTreeMap<PlatformAddress, Option<Credits>>,
    platform_version: &PlatformVersion,
) -> WalletResult<AssetLockFunding> {
    let fee = address_funding_fee_reserve(0, outputs.len(), platform_version)
        .map_err(|error| funding.refused_before_funding(error))?;
    let required =
        required_lock_duffs(outputs, fee).map_err(|error| funding.refused_before_funding(error))?;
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

/// Reserve for a lock before the Core transaction exists. A ChainLock can
/// prove even a large transaction without carrying it. Use the widest output
/// amounts and key-hash addresses, and full SLH witnesses for optional inputs.
pub fn address_funding_fee_reserve(
    input_count: usize,
    output_count: usize,
    platform_version: &PlatformVersion,
) -> WalletResult<Credits> {
    if platform_version.dpp.methods.archive_fee.is_none() {
        return Ok(calculate_address_funding_from_asset_lock_min_required_fee(
            input_count,
            output_count,
            platform_version,
        ));
    }
    let limits = &platform_version.dpp.state_transitions;
    if input_count > usize::from(limits.max_address_inputs)
        || output_count > usize::from(limits.max_address_outputs)
    {
        return Err(PlatformWalletError::InvalidParameter(
            "address funding count exceeds the protocol limit".into(),
        ));
    }
    let outputs = (0..output_count.max(1))
        .map(|i| {
            (
                PlatformAddress::P2pqkh([i as u8; 32]),
                (i != 0).then_some(Credits::MAX),
            )
        })
        .collect();
    address_funding_fee(
        &PlatformWallet::fallback_proof(),
        &outputs,
        input_count,
        platform_version,
    )
}

fn address_funding_fee(
    proof: &AssetLockProof,
    outputs: &BTreeMap<PlatformAddress, Option<Credits>>,
    input_count: usize,
    platform_version: &PlatformVersion,
) -> WalletResult<Credits> {
    let floor = calculate_address_funding_from_asset_lock_min_required_fee(
        input_count,
        outputs.len(),
        platform_version,
    );
    if platform_version.dpp.methods.archive_fee.is_none() {
        return Ok(floor);
    }
    let mut transition = AddressFundingFromAssetLockTransitionV0 {
        asset_lock_proof: proof.clone(),
        outputs: outputs.clone(),
        fee_strategy: remainder_fee_strategy(outputs)?,
        // Leave room for fee bumps between submission attempts.
        user_fee_increase: UserFeeIncrease::MAX,
        signature: vec![0; SignatureScheme::Secp256k1.signature_len()].into(),
        ..Default::default()
    };
    for i in 0..input_count {
        let address = PlatformAddress::P2pqkh([i as u8; 32]);
        transition
            .inputs
            .insert(address, (AddressNonce::MAX, Credits::MAX));
        transition.input_witnesses.push(
            AddressWitness::unsigned_placeholder(&address, Some(KeyType::SLH_DSA_SHA2_128S))
                .ok_or_else(|| {
                    PlatformWalletError::AddressOperation("unknown funding witness size".into())
                })?,
        );
    }
    let bytes = StateTransition::from(transition)
        .serialize_to_bytes()
        .map_err(|e| PlatformWalletError::AddressOperation(e.to_string()))?;
    let archive = archive_fee(ArchiveBytes::legacy(bytes.len() as u64), platform_version)
        .map_err(dash_sdk::Error::Protocol)?;
    floor
        .checked_add(archive)
        .ok_or(PlatformWalletError::InputSumOverflow)
}

pub(crate) fn minimum_address_funding_asset_lock_duffs(
    output_count: usize,
    platform_version: &PlatformVersion,
) -> WalletResult<u64> {
    address_funding_fee_reserve(
        ADDRESS_FUNDING_FROM_ASSET_LOCK_INPUT_COUNT,
        output_count,
        platform_version,
    )
    .map(ceil_credits_to_duffs)
}

fn ceil_credits_to_duffs(credits: Credits) -> u64 {
    credits / CREDITS_PER_DUFF + u64::from(!credits.is_multiple_of(CREDITS_PER_DUFF))
}

async fn validate_recipient_addresses(
    wallet: &PlatformAddressWallet,
    platform_account_index: u32,
    addresses: &BTreeMap<PlatformAddress, Option<Credits>>,
    ownership: RecipientOwnership,
) -> WalletResult<()> {
    validate_recipient_shape(addresses)?;

    let info = wallet.ledger.read().await.map_err(|_| {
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
) -> WalletResult<()> {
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
) -> WalletResult<()>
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
) -> WalletResult<()> {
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
