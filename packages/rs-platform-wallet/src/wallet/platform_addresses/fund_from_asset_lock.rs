//! Orchestrated platform-address funding from a Core asset lock.

use crate::wallet::asset_lock::orchestration::{
    out_point_from_proof, AssetLockFunding, FundingResolution, ResolvedFunding,
};
use crate::wallet::asset_lock::AssetLockBuiltObserver;
use crate::wallet::PlatformAddressWallet;
use crate::WalletResult;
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
use dpp::version::PlatformVersion;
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
    /// All outputs must be P2PKH addresses belonging to `platform_account_index`. Specify amounts
    /// in credits, leaving exactly one `None` to receive the remainder after fees. The wallet
    /// derives the fee index from consensus map order. `_fee_strategy` is ignored for
    /// compatibility; `vec![]` is fine. To pay someone else use
    /// [`Self::fund_from_asset_lock_external`].
    ///
    /// `asset_lock_signer` derives and signs for the credit output without exposing the private key
    /// to the wallet. `address_signer` covers additional Platform inputs (currently none).
    /// Submission starts at `settings.user_fee_increase` and bumps it on consensus error 10506 to
    /// avoid reusing a rejected transaction hash.
    ///
    /// # Cancellation
    ///
    /// Run off the UI thread and let the call finish. The resolver prefers InstantSend for 300
    /// seconds; ChainLock fallback can wait indefinitely. Each submission has a 210-second
    /// ChainLock-height retry budget. Rejection of an InstantSend proof can trigger a second
    /// submission with a ChainLock proof.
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
        )
        .await
    }

    /// Pay other P2PKH addresses from an asset lock, keeping change in this wallet.
    ///
    /// Unlike [`Self::fund_from_asset_lock`], explicit amounts (`Some(credits)`) can go to any
    /// valid P2PKH address. Verify those recipients: a typo can irreversibly pay a stranger. The
    /// single `None` must belong to `platform_account_index`; it receives the entire remainder
    /// after fees. Only owned outputs update wallet balances.
    ///
    /// The same signing, submission, unbounded ChainLock wait and cancellation rules apply. Both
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
    ) -> WalletResult<PlatformAddressChangeSet>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        validate_recipient_addresses(self, platform_account_index, &addresses, ownership).await?;

        let fee_strategy = remainder_fee_strategy(&addresses)?;

        let funding = enforce_asset_lock_amount_covers_address_funding_floor(
            funding,
            addresses.len(),
            self.core().sdk.version(),
        )?;

        let ResolvedFunding {
            proof,
            path,
            tracked_out_point,
        } = match self
            .asset_locks
            .resolve_funding_with_is_timeout_fallback(
                funding,
                AssetLockFundingType::AssetLockAddressTopUp,
                /* destination_index */ 0,
                None,
                asset_lock_signer,
                on_asset_lock_built,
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
        let (submit_result, effective_proof) = self
            .asset_locks
            .submit_with_chain_lock_fallback(
                proof,
                settings,
                None,
                "platform-address top-up",
                |proof, s| {
                    addresses.top_up_with_signers(
                        &self.core().sdk,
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
        let (address_infos, proof_height) = self
            .asset_locks
            .reconcile_asset_lock_submit_result(
                submit_result,
                &proof_out_point,
                &effective_proof,
                None,
            )
            .await?;

        validate_address_infos_complete(&addresses, &address_infos)?;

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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RecipientOwnership {
    /// Every recipient — explicit-amount outputs and the remainder alike — must be a member of the
    /// platform-payment account. This is the legacy "fund my own addresses" behaviour.
    AllOwned,
    /// Explicit-amount (`Some(credits)`) outputs may be any valid P2PKH address, including
    /// addresses this wallet knows nothing about. The single remainder (`None`) output must still
    /// be owned, because it is the change.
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

fn enforce_asset_lock_amount_covers_address_funding_floor(
    funding: AssetLockFunding,
    output_count: usize,
    platform_version: &PlatformVersion,
) -> WalletResult<AssetLockFunding> {
    let required = minimum_address_funding_asset_lock_duffs(output_count, platform_version);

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
) -> WalletResult<()> {
    validate_recipient_shape(addresses)?;

    let wm = wallet.core().wallet_manager.read().await;
    let info = wm
        .get_wallet_info(&wallet.core().wallet_id)
        .ok_or_else(|| {
            PlatformWalletError::WalletNotFound(format!(
                "Wallet {:?} not found in wallet manager",
                hex::encode(wallet.wallet_id())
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
        if !matches!(addr, PlatformAddress::P2pkh(_)) {
            return Err(PlatformWalletError::AddressOperation(
                "Only P2PKH addresses are supported".to_string(),
            ));
        }
    }

    Ok(())
}

fn validate_recipient_map<F>(
    addresses: &BTreeMap<PlatformAddress, Option<Credits>>,
    ownership: RecipientOwnership,
    platform_account_index: u32,
    is_owned: F,
) -> WalletResult<()>
where
    F: Fn(&PlatformP2PKHAddress) -> bool,
{
    validate_recipient_shape(addresses)?;

    for (addr, amount) in addresses {
        let PlatformAddress::P2pkh(hash) = addr else {
            return Err(PlatformWalletError::AddressOperation(
                "Only P2PKH addresses are supported".to_string(),
            ));
        };
        let p2pkh = PlatformP2PKHAddress::new(*hash);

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
