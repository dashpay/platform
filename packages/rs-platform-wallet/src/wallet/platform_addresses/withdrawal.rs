use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use dash_sdk::platform::transition::address_credit_withdrawal::WithdrawAddressFunds;
use dpp::address_funds::{AddressFundsFeeStrategy, AddressFundsFeeStrategyStep, PlatformAddress};
use dpp::fee::Credits;
use dpp::identity::core_script::CoreScript;
use dpp::identity::signer::Signer;
use dpp::identity::KeyType;
use dpp::prelude::AddressNonce;
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::address_credit_withdrawal_transition::v0::AddressCreditWithdrawalTransitionV0;
use dpp::state_transition::address_credit_withdrawal_transition::{
    AddressCreditWithdrawalTransition, MIN_CORE_FEE_PER_BYTE,
};
use dpp::state_transition::{validate_state_transition_size, StateTransition};
use dpp::version::PlatformVersion;
use dpp::withdrawal::{
    max_withdrawal_amount_with_core_fee, min_withdrawal_amount_with_core_fee, Pooling,
};

use super::selection::{
    for_each_witness_kind_subset, placeholder_witnesses, require_non_empty_inputs,
    AutoSelectCandidates,
};
use super::{checked_sum_credits, saturating_sum_credits, InputSelection};
use crate::error::promote_address_nonce_error_or_sdk;
use crate::wallet::identity::network::NoStoredKeyAddressSigner;
use crate::wallet::PlatformAddressWallet;
use crate::{PlatformAddressChangeSet, PlatformWalletError};

/// Planned shape of an automatic withdrawal, shared by preflight and [`PlatformAddressWallet::withdraw`].
///
/// Every input is sized from authoritative on-chain balances (`AddressInfo::fetch_many`), never
/// the local cache, and no signing, broadcast, or Core receive-address consumption happens here.
#[derive(Debug, Clone)]
pub struct WithdrawalPlan {
    /// Adjusted withdraw amounts per input (the fee-source input is reduced by `estimated_fee`).
    pub inputs: BTreeMap<PlatformAddress, Credits>,
    /// Fee strategy targeting the fee-source (largest-balance) input by its `BTreeMap` index.
    pub fee_strategy: AddressFundsFeeStrategy,
    /// Net credits withdrawn (`Σ inputs − estimated_fee` for full sweep, or the requested amount).
    pub net_withdrawable: Credits,
    /// Estimated withdrawal transition fee reserved on the fee-source input (no change output).
    pub estimated_fee: Credits,
    /// Minimum withdrawable amount at the chosen Core fee rate.
    pub min_withdrawable: Credits,
    /// Maximum amount this account can withdraw in one transition.
    pub max_withdrawable: Credits,
}

impl PlatformAddressWallet {
    /// Withdraw platform credits to a Core L1 address (P2PKH or P2SH).
    ///
    /// Automatic selection (`Auto` / `AutoForAmount`) shares [`Self::plan_withdrawal`] with the
    /// preflight APIs, picks the largest-balance input as fee source, refuses signers that request
    /// storing a `P2pqkh` public key on Platform, and defaults `platform_version` to
    /// `self.sdk.version()`.
    #[allow(clippy::too_many_arguments)]
    pub async fn withdraw<S: Signer<PlatformAddress> + Send + Sync>(
        &self,
        account_index: u32,
        input_selection: InputSelection,
        output_script: CoreScript,
        core_fee_per_byte: u32,
        fee_strategy: AddressFundsFeeStrategy,
        platform_version: Option<&PlatformVersion>,
        address_signer: &S,
    ) -> Result<PlatformAddressChangeSet, PlatformWalletError> {
        if !output_script.is_p2pkh() && !output_script.is_p2sh() {
            return Err(PlatformWalletError::AddressOperation(
                "Output script must be P2PKH or P2SH".to_string(),
            ));
        }

        let (address_infos, proof_height) = match input_selection {
            InputSelection::Explicit(inputs) => {
                require_non_empty_inputs(&inputs, "Withdrawal")?;
                self.sdk
                    .withdraw_address_funds(
                        inputs,
                        None,
                        fee_strategy,
                        core_fee_per_byte,
                        Pooling::Never,
                        output_script,
                        address_signer,
                        None,
                    )
                    .await
                    .map_err(promote_address_nonce_error_or_sdk)?
            }
            InputSelection::ExplicitWithNonces(inputs) => {
                require_non_empty_inputs(&inputs, "Withdrawal")?;
                self.sdk
                    .withdraw_address_funds_with_nonce(
                        inputs,
                        None,
                        fee_strategy,
                        core_fee_per_byte,
                        Pooling::Never,
                        output_script,
                        address_signer,
                        None,
                    )
                    .await
                    .map_err(promote_address_nonce_error_or_sdk)?
            }
            selection @ (InputSelection::Auto | InputSelection::AutoForAmount(_)) => {
                let amount = match selection {
                    InputSelection::AutoForAmount(amount) => Some(amount),
                    _ => None,
                };
                // Automatic fee reservation does not budget for storing a P2pqkh public key.
                let address_signer = NoStoredKeyAddressSigner::new(address_signer);
                let plan = self
                    .plan_withdrawal(
                        account_index,
                        amount,
                        core_fee_per_byte,
                        &address_signer,
                        platform_version,
                    )
                    .await?;
                self.sdk
                    .withdraw_address_funds(
                        plan.inputs,
                        None,
                        plan.fee_strategy,
                        core_fee_per_byte,
                        Pooling::Never,
                        output_script,
                        &address_signer,
                        None,
                    )
                    .await
                    .map_err(|error| {
                        if address_signer.refused_a_stored_key() {
                            stored_input_key_withdrawal_refusal()
                        } else {
                            promote_address_nonce_error_or_sdk(error)
                        }
                    })?
            }
        };

        Ok(self
            .reconcile_address_infos(&address_infos, proof_height, "address withdrawal")
            .await)
    }

    /// Preflight a full-balance withdrawal for `account_index` using `P2pkh` addresses alone.
    pub async fn preflight_withdrawal(
        &self,
        account_index: u32,
        core_fee_per_byte: u32,
    ) -> Result<WithdrawalPlan, PlatformWalletError> {
        self.plan_withdrawal_from_p2pkh(account_index, None, core_fee_per_byte, None)
            .await
    }

    /// Preflight a full-balance withdrawal including `P2pqkh` addresses `address_signer` can sign.
    pub async fn preflight_withdrawal_with_signer<S: Signer<PlatformAddress> + Send + Sync>(
        &self,
        account_index: u32,
        core_fee_per_byte: u32,
        address_signer: &S,
    ) -> Result<WithdrawalPlan, PlatformWalletError> {
        self.plan_withdrawal(account_index, None, core_fee_per_byte, address_signer, None)
            .await
    }

    /// Preflight a withdrawal of `amount` credits using `P2pkh` addresses alone.
    pub async fn preflight_withdrawal_amount(
        &self,
        account_index: u32,
        amount: Credits,
        core_fee_per_byte: u32,
    ) -> Result<WithdrawalPlan, PlatformWalletError> {
        self.plan_withdrawal_from_p2pkh(account_index, Some(amount), core_fee_per_byte, None)
            .await
    }

    /// Preflight a withdrawal of `amount` credits including signer-supported `P2pqkh` addresses.
    pub async fn preflight_withdrawal_amount_with_signer<
        S: Signer<PlatformAddress> + Send + Sync,
    >(
        &self,
        account_index: u32,
        amount: Credits,
        core_fee_per_byte: u32,
        address_signer: &S,
    ) -> Result<WithdrawalPlan, PlatformWalletError> {
        self.plan_withdrawal(
            account_index,
            Some(amount),
            core_fee_per_byte,
            address_signer,
            None,
        )
        .await
    }

    /// Plan an automatic withdrawal (full sweep or `Some(amount)`) across signer-spendable addresses.
    pub(crate) async fn plan_withdrawal<S: Signer<PlatformAddress>>(
        &self,
        account_index: u32,
        amount: Option<Credits>,
        core_fee_per_byte: u32,
        address_signer: &S,
        explicit_version: Option<&PlatformVersion>,
    ) -> Result<WithdrawalPlan, PlatformWalletError> {
        let (candidates, p2pqkh_key_types) = self
            .spendable_candidate_addresses(account_index, address_signer, explicit_version)
            .await?;
        self.plan_withdrawal_inner(
            candidates,
            &p2pqkh_key_types,
            amount,
            core_fee_per_byte,
            explicit_version,
        )
        .await
    }

    /// Plan an automatic withdrawal across `account_index`'s `P2pkh` addresses alone.
    pub(crate) async fn plan_withdrawal_from_p2pkh(
        &self,
        account_index: u32,
        amount: Option<Credits>,
        core_fee_per_byte: u32,
        explicit_version: Option<&PlatformVersion>,
    ) -> Result<WithdrawalPlan, PlatformWalletError> {
        let candidates = self.candidate_address_set(account_index).await?;
        self.plan_withdrawal_inner(
            candidates,
            &BTreeMap::new(),
            amount,
            core_fee_per_byte,
            explicit_version,
        )
        .await
    }

    /// Core planner shared by all preflight and automatic-withdrawal entry points.
    async fn plan_withdrawal_inner(
        &self,
        candidate_addresses: BTreeSet<PlatformAddress>,
        p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
        amount: Option<Credits>,
        core_fee_per_byte: u32,
        explicit_version: Option<&PlatformVersion>,
    ) -> Result<WithdrawalPlan, PlatformWalletError> {
        if candidate_addresses.is_empty() {
            return Err(PlatformWalletError::AddressOperation(
                "No funded addresses available for withdrawal".to_string(),
            ));
        }

        let lookup_limit = explicit_version
            .unwrap_or_else(|| self.sdk.version())
            .drive_abci
            .query
            .max_returned_elements as usize;
        let funded = self
            .fetch_authoritative_balances(candidate_addresses, lookup_limit)
            .await?;

        // Read the version *after* the balance fetch so an unpinned SDK learns the network
        // protocol version from the proof before sizing limits and fees.
        let platform_version = explicit_version.unwrap_or_else(|| self.sdk.version());
        let selected = select_withdrawable_inputs(funded, platform_version)?;

        match amount {
            None => reserve_withdrawal_fee_on_largest_input(
                selected,
                p2pqkh_key_types,
                core_fee_per_byte,
                platform_version,
            ),
            Some(amount) => plan_withdrawal_of_amount(
                selected,
                p2pqkh_key_types,
                amount,
                core_fee_per_byte,
                platform_version,
            ),
        }
    }
}

/// Filter funded addresses to those clearing `min_input_amount`, returning `OnlyDustInputs` if
/// every funded address is sub-minimum.
fn select_withdrawable_inputs<I>(
    funded: I,
    platform_version: &PlatformVersion,
) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError>
where
    I: IntoIterator<Item = (PlatformAddress, Credits)>,
{
    let min_input_amount = platform_version
        .dpp
        .state_transitions
        .address_funds
        .min_input_amount;

    let mut selected = BTreeMap::new();
    let mut sub_min_count: usize = 0;
    let mut sub_min_aggregate: Credits = 0;

    for (address, balance) in funded {
        if balance >= min_input_amount {
            selected.insert(address, balance);
        } else if balance > 0 {
            sub_min_count = sub_min_count.saturating_add(1);
            sub_min_aggregate = sub_min_aggregate.saturating_add(balance);
        }
    }

    if selected.is_empty() {
        if sub_min_count > 0 {
            return Err(PlatformWalletError::OnlyDustInputs {
                sub_min_count,
                sub_min_aggregate,
                min_input_amount,
            });
        }
        return Err(PlatformWalletError::AddressOperation(
            "No funded addresses available for withdrawal".to_string(),
        ));
    }

    Ok(selected)
}

/// Minimum net withdrawal accepted by `platform_version` at `core_fee_per_byte` (clamped at
/// `MIN_CORE_FEE_PER_BYTE`).
fn min_withdrawal_amount_for(
    core_fee_per_byte: u32,
    platform_version: &PlatformVersion,
) -> Credits {
    let core_fee_per_byte = core_fee_per_byte.max(MIN_CORE_FEE_PER_BYTE);
    if platform_version
        .dpp
        .state_transitions
        .address_funds
        .validate_credit_withdrawal_structure
        == 0
    {
        platform_version.system_limits.min_withdrawal_amount
    } else {
        min_withdrawal_amount_with_core_fee(core_fee_per_byte, platform_version)
    }
}

/// Maximum withdrawal accepted by `platform_version` at `core_fee_per_byte` (clamped at
/// `MIN_CORE_FEE_PER_BYTE`).
fn max_withdrawal_amount_for(
    core_fee_per_byte: u32,
    platform_version: &PlatformVersion,
) -> Result<Credits, PlatformWalletError> {
    max_withdrawal_amount_with_core_fee(
        core_fee_per_byte.max(MIN_CORE_FEE_PER_BYTE),
        platform_version,
    )
    .map_err(|e| PlatformWalletError::AddressOperation(e.to_string()))
}

/// Plan a full-sweep withdrawal, reserving `estimated_fee` on the largest-balance input (ties
/// broken by first `BTreeMap` entry) and enforcing input-count, byte-size, and min/max bounds.
fn reserve_withdrawal_fee_on_largest_input(
    mut selected: BTreeMap<PlatformAddress, Credits>,
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    core_fee_per_byte: u32,
    platform_version: &PlatformVersion,
) -> Result<WithdrawalPlan, PlatformWalletError> {
    let max_address_inputs = platform_version.dpp.state_transitions.max_address_inputs as usize;
    if selected.len() > max_address_inputs {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Too many funded addresses to withdraw at once: {} addresses clear the \
             per-input minimum but the protocol allows at most {} inputs per \
             withdrawal. Consolidate funds onto fewer addresses, then withdraw.",
            selected.len(),
            max_address_inputs
        )));
    }

    let size = withdrawal_size_with_full_witnesses(
        &selected,
        p2pqkh_key_types,
        core_fee_per_byte,
        platform_version,
    )?;
    if let Err(too_large) = validate_state_transition_size(size as u64, platform_version) {
        let post_quantum = selected.keys().filter(|a| a.is_p2pqkh()).count();
        return Err(PlatformWalletError::AddressOperation(format!(
            "Withdrawing from every funded address makes a transition of {} bytes, above \
             the limit of {}: {post_quantum} of its {} inputs are post-quantum addresses, \
             whose witnesses are several kilobytes each. Withdraw an amount instead, or \
             consolidate funds onto fewer addresses, then withdraw.",
            too_large.actual_size_bytes(),
            too_large.max_size_bytes(),
            selected.len(),
        )));
    }

    let accumulated = saturating_sum_credits(selected.values().copied());
    let estimated_fee = AddressCreditWithdrawalTransition::estimate_min_fee(
        selected.len(),
        false,
        platform_version,
    );

    // Keep the first occurrence of the maximum balance for deterministic tie-breaking.
    let (fee_source_index, fee_source_addr, fee_source_balance) = selected
        .iter()
        .enumerate()
        .fold(None, |best, (idx, (&addr, &balance))| match best {
            Some((_, _, best_balance)) if best_balance >= balance => best,
            _ => Some((idx, addr, balance)),
        })
        .ok_or_else(|| {
            PlatformWalletError::AddressOperation(
                "No funded addresses available for withdrawal".to_string(),
            )
        })?;

    let min_input_amount = platform_version
        .dpp
        .state_transitions
        .address_funds
        .min_input_amount;
    let min_withdrawal_amount = min_withdrawal_amount_for(core_fee_per_byte, platform_version);
    let max_withdrawal_amount = max_withdrawal_amount_for(core_fee_per_byte, platform_version)?;

    let withdraw_total = accumulated.saturating_sub(estimated_fee);
    if accumulated <= estimated_fee || withdraw_total < min_withdrawal_amount {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Insufficient balance for withdrawal fee: available {} credits, \
             estimated fee {}, leaving {} below the minimum withdrawal amount {}",
            accumulated, estimated_fee, withdraw_total, min_withdrawal_amount
        )));
    }
    if withdraw_total > max_withdrawal_amount {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Withdrawal amount {} exceeds the maximum single withdrawal of {} \
             credits. Withdraw to fewer addresses at a time, or split the \
             withdrawal into multiple transactions.",
            withdraw_total, max_withdrawal_amount
        )));
    }

    let max_withdrawable = withdrawal_ceiling(
        &reachable_selections(
            selected.clone(),
            p2pqkh_key_types,
            core_fee_per_byte,
            platform_version,
        )?,
        max_withdrawal_amount,
    );

    let fee_source_amount = fee_source_balance.saturating_sub(estimated_fee);
    if fee_source_amount < min_input_amount {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Cannot reserve withdrawal fee on the fee-source input: largest input \
             balance {} minus estimated fee {} leaves {}, below the minimum input \
             amount {}. Consolidate funds onto fewer addresses or fund the largest \
             address more before withdrawing.",
            fee_source_balance, estimated_fee, fee_source_amount, min_input_amount
        )));
    }

    selected.insert(fee_source_addr, fee_source_amount);
    let fee_source_index_u16: u16 = fee_source_index.try_into().map_err(|_| {
        PlatformWalletError::AddressOperation(format!(
            "Too many withdrawal inputs: fee-source index {} exceeds u16::MAX",
            fee_source_index
        ))
    })?;

    Ok(WithdrawalPlan {
        min_withdrawable: min_withdrawal_amount,
        max_withdrawable,
        inputs: selected,
        fee_strategy: vec![AddressFundsFeeStrategyStep::DeductFromInput(
            fee_source_index_u16,
        )],
        net_withdrawable: withdraw_total,
        estimated_fee,
    })
}

/// Upper-bound serialized byte size of a withdrawal for `inputs` using full placeholder witnesses,
/// `AddressNonce::MAX`, and a P2PKH output script (the longer supported Core script).
fn withdrawal_size_with_full_witnesses(
    inputs: &BTreeMap<PlatformAddress, Credits>,
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    core_fee_per_byte: u32,
    platform_version: &PlatformVersion,
) -> Result<usize, PlatformWalletError> {
    let input_witnesses = placeholder_witnesses(inputs, p2pqkh_key_types).ok_or_else(|| {
        PlatformWalletError::AddressOperation(
            "Internal selection error: a selected input has no witness of a known size".to_string(),
        )
    })?;
    let withdrawal: StateTransition = match platform_version
        .dpp
        .state_transitions
        .address_funds
        .credit_withdrawal
    {
        0 => AddressCreditWithdrawalTransitionV0 {
            inputs: inputs
                .iter()
                .map(|(address, credits)| (*address, (AddressNonce::MAX, *credits)))
                .collect(),
            output: None,
            fee_strategy: vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            core_fee_per_byte,
            pooling: Pooling::Never,
            output_script: CoreScript::new_p2pkh([0; 20]),
            user_fee_increase: 0,
            input_witnesses,
        }
        .into(),
        version => {
            return Err(PlatformWalletError::AddressOperation(format!(
                "could not work out the size of the withdrawal: this wallet does not know \
                 version {version} of the address credit withdrawal transition"
            )))
        }
    };
    withdrawal
        .serialize_to_bytes()
        .map(|bytes| bytes.len())
        .map_err(|e| {
            PlatformWalletError::AddressOperation(format!(
                "could not work out the size of the withdrawal: {e}"
            ))
        })
}

fn stored_input_key_withdrawal_refusal() -> PlatformWalletError {
    PlatformWalletError::AddressOperation(
        "The address signer asked Platform to store an input's public key, which costs more \
         than the fee automatic input selection leaves on the paying input; nothing was sent. \
         Sign without storing keys, or name the inputs and their amounts, leaving the input \
         the fee strategy deducts from the cost of storing the key."
            .to_string(),
    )
    .before_dispatch()
}

/// Reachable subset of candidates: `(addresses balance-desc, total balance, estimated fee)`.
type ReachableSelection = (AutoSelectCandidates, Credits, Credits);

/// Enumerate every witness-kind prefix subset of `withdrawable` that satisfies `max_address_inputs`,
/// `validate_state_transition_size`, and fee headroom on its largest address.
fn reachable_selections(
    withdrawable: BTreeMap<PlatformAddress, Credits>,
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    core_fee_per_byte: u32,
    platform_version: &PlatformVersion,
) -> Result<Vec<ReachableSelection>, PlatformWalletError> {
    let max_address_inputs = platform_version.dpp.state_transitions.max_address_inputs as usize;
    let min_input_amount = platform_version
        .dpp
        .state_transitions
        .address_funds
        .min_input_amount;

    let mut candidates: AutoSelectCandidates = withdrawable.into_iter().collect();
    candidates.sort_by_key(|candidate| Reverse(candidate.1));

    let mut reachable = Vec::new();
    for_each_witness_kind_subset(
        &candidates,
        None,
        p2pqkh_key_types,
        max_address_inputs,
        |inputs| {
            let Some(&(_, fee_source_balance)) = inputs.first() else {
                return Ok(());
            };
            let fee = AddressCreditWithdrawalTransition::estimate_min_fee(
                inputs.len(),
                false,
                platform_version,
            );
            if fee_source_balance.saturating_sub(fee) < min_input_amount {
                return Ok(());
            }
            let size = withdrawal_size_with_full_witnesses(
                &inputs.iter().copied().collect(),
                p2pqkh_key_types,
                core_fee_per_byte,
                platform_version,
            )?;
            if validate_state_transition_size(size as u64, platform_version).is_err() {
                return Ok(());
            }
            let covered = saturating_sum_credits(inputs.iter().map(|(_, balance)| *balance));
            reachable.push((inputs, covered, fee));
            Ok(())
        },
    )?;
    Ok(reachable)
}

fn withdrawal_ceiling(reachable: &[ReachableSelection], max_withdrawal_amount: Credits) -> Credits {
    reachable
        .iter()
        .map(|(_, covered, fee)| covered.saturating_sub(*fee))
        .max()
        .unwrap_or(0)
        .min(max_withdrawal_amount)
}

/// Plan a withdrawal of exactly `amount` credits from `withdrawable` using the fewest reachable
/// inputs, keeping surplus (at least the fee) on the largest input first and then smallest inputs.
fn plan_withdrawal_of_amount(
    withdrawable: BTreeMap<PlatformAddress, Credits>,
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    amount: Credits,
    core_fee_per_byte: u32,
    platform_version: &PlatformVersion,
) -> Result<WithdrawalPlan, PlatformWalletError> {
    let min_input_amount = platform_version
        .dpp
        .state_transitions
        .address_funds
        .min_input_amount;
    let min_withdrawable = min_withdrawal_amount_for(core_fee_per_byte, platform_version);

    let Some(largest_balance) = withdrawable.values().copied().max() else {
        return Err(PlatformWalletError::AddressOperation(
            "No funded addresses available for withdrawal".to_string(),
        ));
    };

    let reachable = reachable_selections(
        withdrawable,
        p2pqkh_key_types,
        core_fee_per_byte,
        platform_version,
    )?;
    if reachable.is_empty() {
        let fee = AddressCreditWithdrawalTransition::estimate_min_fee(1, false, platform_version);
        return Err(PlatformWalletError::AddressOperation(format!(
            "Cannot reserve the withdrawal fee: the largest address holds {} credits, and it \
             must keep the fee of {} on top of giving at least {}. Consolidate funds onto one \
             address before withdrawing.",
            largest_balance, fee, min_input_amount
        )));
    }
    let max_withdrawable = withdrawal_ceiling(
        &reachable,
        max_withdrawal_amount_for(core_fee_per_byte, platform_version)?,
    );

    if max_withdrawable < min_withdrawable {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Insufficient balance for withdrawal: at most {} credits can be withdrawn after \
             the fee, below the minimum withdrawal amount {}",
            max_withdrawable, min_withdrawable
        )));
    }
    if amount < min_withdrawable || amount > max_withdrawable {
        return Err(PlatformWalletError::WithdrawalAmountOutOfRange {
            requested: amount,
            min: min_withdrawable,
            max: max_withdrawable,
        });
    }

    let Some((candidates, covered, estimated_fee)) = reachable
        .iter()
        .filter(|(_, covered, fee)| *covered >= amount.saturating_add(*fee))
        .min_by_key(|(inputs, covered, _)| (inputs.len(), Reverse(*covered)))
    else {
        return Err(PlatformWalletError::WithdrawalAmountOutOfRange {
            requested: amount,
            min: min_withdrawable,
            max: max_withdrawable,
        });
    };

    let input_count = candidates.len();
    let Some(&(fee_source, fee_source_balance)) = candidates.first() else {
        return Err(PlatformWalletError::AddressOperation(
            "Internal selection error: a reachable selection has no input".to_string(),
        ));
    };
    let estimated_fee = *estimated_fee;
    let mut inputs: BTreeMap<PlatformAddress, Credits> = candidates.iter().copied().collect();
    let mut surplus = covered.saturating_sub(amount);

    let kept_on_fee_source = surplus.min(fee_source_balance.saturating_sub(min_input_amount));
    inputs.insert(
        fee_source,
        fee_source_balance.saturating_sub(kept_on_fee_source),
    );
    surplus = surplus.saturating_sub(kept_on_fee_source);

    for (address, balance) in candidates.iter().skip(1).rev() {
        if surplus == 0 {
            break;
        }
        let kept = surplus.min(balance.saturating_sub(min_input_amount));
        inputs.insert(*address, balance.saturating_sub(kept));
        surplus = surplus.saturating_sub(kept);
    }

    if surplus > 0 {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Cannot withdraw {} credits from {} addresses: each must give at least {} \
             credits. Consolidate funds onto fewer addresses, or withdraw a larger amount.",
            amount, input_count, min_input_amount
        )));
    }

    let planned = checked_sum_credits(inputs.values().copied())?;
    if planned != amount || kept_on_fee_source < estimated_fee {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Internal selection error: planned {planned} credits for a withdrawal of \
             {amount}, keeping {kept_on_fee_source} for a fee of {estimated_fee}"
        )));
    }

    let fee_source_index = inputs
        .keys()
        .position(|address| *address == fee_source)
        .and_then(|index| u16::try_from(index).ok())
        .ok_or_else(|| {
            PlatformWalletError::AddressOperation(
                "Internal selection error: the fee-source address is not among the inputs"
                    .to_string(),
            )
        })?;

    Ok(WithdrawalPlan {
        inputs,
        fee_strategy: vec![AddressFundsFeeStrategyStep::DeductFromInput(
            fee_source_index,
        )],
        net_withdrawable: amount,
        estimated_fee,
        min_withdrawable,
        max_withdrawable,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use dash_sdk::query_types::{AddressInfo, AddressInfos};
    use dpp::address_funds::AddressWitness;
    use dpp::platform_value::BinaryData;
    use dpp::state_transition::address_credit_withdrawal_transition::methods::AddressCreditWithdrawalTransitionMethodsV0;
    use dpp::ProtocolError;
    use key_wallet::bip32::ChildIndex;
    use key_wallet::managed_account::managed_platform_account::ManagedPlatformAccount;
    use key_wallet::Network;
    use tokio::sync::RwLock;

    use super::*;
    use crate::test_support::{cold_mock_sdk_on_network_at, platform_address_wallet_in};
    use crate::wallet::platform_addresses::p2pqkh::signer::P2pqkhSeedSigner;
    use crate::wallet::platform_addresses::test_harness::{
        addr_info, answer_funding_first, assert_addr_op_err, cold_sdks_below_p2pqkh_activation,
        empty_platform_pool, ml_dsa_65_map, p2pkh, p2pkh_lead, p2pkh_raw, p2pqkh, p2pqkh_book,
        p2pqkh_only_signer, pool_entry_for, test_seed, wallet_manager_with_empty_wallet,
        wallet_on_with_p2pqkh,
    };
    use crate::PaymentDelivery;

    const DASH: Credits = 100_000_000_000;
    const RATE: u32 = 1;

    fn fee_at(n: usize, pv: &PlatformVersion) -> Credits {
        AddressCreditWithdrawalTransition::estimate_min_fee(n, false, pv)
    }

    fn lead(entries: &[(u8, Credits)]) -> BTreeMap<PlatformAddress, Credits> {
        entries.iter().map(|&(b, v)| (p2pkh_lead(b), v)).collect()
    }

    fn pq_bals(n: u8) -> BTreeMap<PlatformAddress, Credits> {
        (1..=n)
            .map(|i| (p2pqkh(i), u64::from(n - i + 1) * DASH))
            .collect()
    }

    fn sweep(
        inputs: BTreeMap<PlatformAddress, Credits>,
        pv: &PlatformVersion,
    ) -> Result<WithdrawalPlan, PlatformWalletError> {
        reserve_withdrawal_fee_on_largest_input(inputs, &BTreeMap::new(), RATE, pv)
    }

    fn amount_plan(
        bal: &BTreeMap<PlatformAddress, Credits>,
        amount: Credits,
    ) -> Result<WithdrawalPlan, PlatformWalletError> {
        let pv = PlatformVersion::latest();
        plan_withdrawal_of_amount(bal.clone(), &BTreeMap::new(), amount, RATE, pv)
    }

    fn assert_valid_plan(
        p: &WithdrawalPlan,
        bal: &BTreeMap<PlatformAddress, Credits>,
        amount: Credits,
    ) {
        let pv = PlatformVersion::latest();
        let min_in = pv.dpp.state_transitions.address_funds.min_input_amount;
        assert_eq!(p.net_withdrawable, amount);
        assert_eq!(p.inputs.values().sum::<Credits>(), amount);
        assert!(p.inputs.len() <= pv.dpp.state_transitions.max_address_inputs as usize);
        assert_eq!(p.estimated_fee, fee_at(p.inputs.len(), pv));
        assert!(p.inputs.iter().all(|(a, &v)| v >= min_in && v <= bal[a]));
        let [AddressFundsFeeStrategyStep::DeductFromInput(idx)] = p.fee_strategy.as_slice() else {
            panic!("expected DeductFromInput, got {:?}", p.fee_strategy);
        };
        let (src, planned) = p.inputs.iter().nth(*idx as usize).expect("fee source");
        assert!(bal[src] - planned >= p.estimated_fee);
        assert_eq!(bal[src], *bal.values().max().expect("non-empty"));
    }

    fn assert_out_of_range(res: Result<WithdrawalPlan, PlatformWalletError>, exp_max: Credits) {
        assert!(
            matches!(res, Err(PlatformWalletError::WithdrawalAmountOutOfRange { max, .. }) if max == exp_max),
            "expected WithdrawalAmountOutOfRange(max={exp_max}), got {res:?}"
        );
    }

    #[test]
    fn sweep_fee_reservation_bounds_and_dust_filtering() {
        let pv = PlatformVersion::latest();
        let min_in = pv.dpp.state_transitions.address_funds.min_input_amount;
        let min_w = min_withdrawal_amount_for(RATE, pv);
        let (f1, f2, f3) = (fee_at(1, pv), fee_at(2, pv), fee_at(3, pv));

        type InputSpec = (u8, Credits);

        let cases: &[(&[InputSpec], u8, u16)] = &[
            (&[(1, f1 + DASH)], 1, 0),
            (&[(1, DASH / 1000), (9, 10 * DASH)], 9, 1),
            (&[(1, 10 * DASH), (5, DASH / 100), (9, DASH / 50)], 1, 0),
            (&[(1, min_in), (9, f2 + DASH)], 9, 1),
            (
                &[(1, 100_000_000), (9, f2 + dpp::dash_to_credits!(0.0488))],
                9,
                1,
            ),
            (
                &[
                    (1, DASH / 100),
                    (4, DASH / 20),
                    (7, 5 * DASH),
                    (9, DASH / 50),
                ],
                7,
                2,
            ),
        ];
        for &(entries, src_byte, exp_idx) in cases {
            let bal = lead(entries);
            let fee = fee_at(bal.len(), pv);
            let p = sweep(bal.clone(), pv).expect("sweep");
            assert_eq!(
                p.fee_strategy,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(exp_idx)]
            );
            assert_eq!(
                (p.estimated_fee, p.net_withdrawable),
                (fee, bal.values().sum::<Credits>() - fee)
            );
            let src = p2pkh_lead(src_byte);
            for (a, &req) in &p.inputs {
                assert!(req <= bal[a] && req == if *a == src { bal[a] - fee } else { bal[a] });
            }
        }

        let half = (f3 + min_in - 1) / 2;
        for bad in [
            lead(&[(1, f1 - 1)]),
            lead(&[(4, f1 + min_w - 1)]),
            lead(&[(2, min_w + min_in), (9, f2 + min_in - 1)]),
            lead(&[(1, half), (5, half), (9, f3 + min_in - 1)]),
        ] {
            assert_addr_op_err(sweep(bad, pv), "");
        }

        // v13 vs v14 Core-fee floor & zero-rate clamping.
        let v13 = PlatformVersion::get(13).expect("v13");
        let v14 = PlatformVersion::get(14).expect("v14");
        let bare = v14.system_limits.min_withdrawal_amount;
        assert!(min_withdrawal_amount_for(RATE, v14) > bare);
        assert_eq!(min_withdrawal_amount_for(RATE, v13), bare);
        assert_eq!(
            min_withdrawal_amount_for(0, v14),
            min_withdrawal_amount_for(MIN_CORE_FEE_PER_BYTE, v14)
        );
        assert_eq!(
            sweep(lead(&[(4, fee_at(1, v13) + bare)]), v13)
                .expect("v13")
                .net_withdrawable,
            bare
        );
        assert_addr_op_err(sweep(lead(&[(4, fee_at(1, v14) + bare)]), v14), "");
        let v14_min = min_withdrawal_amount_for(RATE, v14);
        assert_eq!(
            sweep(lead(&[(4, fee_at(1, v14) + v14_min)]), v14)
                .expect("v14")
                .net_withdrawable,
            v14_min
        );

        // Max inputs and max withdrawal bounds.
        let max_in = pv.dpp.state_transitions.max_address_inputs as usize;
        let over: BTreeMap<_, _> = (0..=max_in).map(|i| (p2pkh_lead(i as u8), DASH)).collect();
        assert_addr_op_err(sweep(over, pv), "at most");
        let max_w = max_withdrawal_amount_with_core_fee(RATE, pv).expect("max");
        assert!(max_w > pv.system_limits.max_withdrawal_amount);
        sweep(lead(&[(7, f1 + max_w)]), pv).expect("at max");
        assert_addr_op_err(
            sweep(lead(&[(7, f1 + max_w + 1)]), pv),
            "exceeds the maximum",
        );

        // Dust filtering.
        let kept = select_withdrawable_inputs(
            [
                (p2pkh_lead(1), min_in - 1),
                (p2pkh_lead(5), min_in),
                (p2pkh_lead(9), DASH),
            ],
            pv,
        )
        .expect("drops dust");
        assert_eq!(kept, lead(&[(5, min_in), (9, DASH)]));
        let (da, db) = (min_in - 1, min_in / 2);
        assert!(matches!(
            select_withdrawable_inputs([(p2pkh_lead(1), da), (p2pkh_lead(9), db)], pv),
            Err(PlatformWalletError::OnlyDustInputs {
                sub_min_count: 2,
                sub_min_aggregate,
                min_input_amount,
            }) if sub_min_aggregate == da + db && min_input_amount == min_in
        ));
        assert_addr_op_err(
            select_withdrawable_inputs([(p2pkh_lead(1), 0), (p2pkh_lead(9), 0)], pv),
            "",
        );
    }

    #[test]
    fn amount_plan_selection_bounds_caps_and_ceilings() {
        let pv = PlatformVersion::latest();
        let min_in = pv.dpp.state_transitions.address_funds.min_input_amount;
        let min_w = min_withdrawal_amount_for(RATE, pv);

        let b1 = lead(&[(1, DASH), (2, 3 * DASH), (9, 4 * DASH)]);
        let p = amount_plan(&b1, 5 * DASH).expect("2 inputs");
        assert_eq!(p.inputs, lead(&[(2, 3 * DASH), (9, 2 * DASH)]));
        assert_eq!(
            p.fee_strategy,
            vec![AddressFundsFeeStrategyStep::DeductFromInput(1)]
        );
        assert_valid_plan(&p, &b1, 5 * DASH);

        let b2 = lead(&[(1, 4 * DASH), (2, 3 * DASH), (3, DASH)]);
        let p1 = amount_plan(&b2, DASH).expect("1 input");
        assert_eq!(p1.inputs, lead(&[(1, DASH)]));
        assert_valid_plan(&p1, &b2, DASH);

        let sw = sweep(b2.clone(), pv).expect("sweep");
        let ceil = amount_plan(&b2, sw.net_withdrawable).expect("ceiling");
        assert_eq!(ceil.inputs, sw.inputs);
        assert_eq!(ceil.fee_strategy, sw.fee_strategy);
        assert_eq!(ceil.estimated_fee, sw.estimated_fee);
        assert_eq!(ceil.max_withdrawable, sw.net_withdrawable);
        assert_eq!(ceil.min_withdrawable, sw.min_withdrawable);

        let max2 = 8 * DASH - fee_at(3, pv);
        for req in [min_w - 1, max2 + 1] {
            assert!(matches!(
                amount_plan(&b2, req),
                Err(PlatformWalletError::WithdrawalAmountOutOfRange { requested, min, max })
                    if requested == req && min == min_w && max == max2
            ));
        }
        for req in [min_w, max2] {
            assert_valid_plan(&amount_plan(&b2, req).expect("bound"), &b2, req);
        }

        let eq = lead(&[(1, DASH), (2, DASH)]);
        let amt = DASH + min_in / 2;
        let p = amount_plan(&eq, amt).expect("spill");
        assert_eq!(p.inputs, lead(&[(1, min_in), (2, DASH - min_in / 2)]));
        assert_valid_plan(&p, &eq, amt);

        let max_in = pv.dpp.state_transitions.max_address_inputs as usize;
        let many: BTreeMap<_, _> = (0..max_in as u8 + 4)
            .map(|b| (p2pkh_lead(b), DASH))
            .collect();
        let max_m = max_in as Credits * DASH - fee_at(max_in, pv);
        let pm = amount_plan(&many, max_m).expect("max_in");
        assert_eq!(pm.inputs.len(), max_in);
        assert_valid_plan(&pm, &many, max_m);
        assert_out_of_range(amount_plan(&many, max_m + 1), max_m);

        assert!(fee_at(2, pv) - fee_at(1, pv) > min_in);
        let pair = lead(&[(1, 4 * DASH), (2, min_in)]);
        let ceiling = 4 * DASH - fee_at(1, pv);
        let pp = amount_plan(&pair, ceiling).expect("skips dust-fee peer");
        assert_eq!((pp.max_withdrawable, pp.inputs.len()), (ceiling, 1));
        assert_valid_plan(&pp, &pair, ceiling);
        let sw_pair = sweep(pair, pv).expect("sweep");
        assert_eq!(sw_pair.inputs.len(), 2);
        assert_eq!(sw_pair.net_withdrawable, 4 * DASH + min_in - fee_at(2, pv));
        assert_eq!(sw_pair.max_withdrawable, ceiling);

        let each = fee_at(1, pv) + min_in - 1;
        assert_addr_op_err(
            amount_plan(&lead(&[(1, each), (2, each)]), min_in),
            "Cannot reserve the withdrawal fee",
        );
        assert_addr_op_err(amount_plan(&lead(&[(1, each)]), DASH), "");

        let v15 = PlatformVersion::get(15).expect("v15");
        assert_eq!(
            max_withdrawal_amount_for(RATE, v15).expect("v15"),
            v15.system_limits.max_withdrawal_amount
        );
        let pmax = max_withdrawal_amount_for(RATE, pv).expect("max");
        assert!(pmax > pv.system_limits.max_withdrawal_amount);
        let huge = lead(&[(1, pmax + 10 * DASH)]);
        let ph = amount_plan(&huge, pmax).expect("pmax");
        assert_eq!(ph.max_withdrawable, pmax);
        assert_valid_plan(&ph, &huge, pmax);
        assert_out_of_range(amount_plan(&huge, pmax + 1), pmax);
        let exact = lead(&[(1, pmax + fee_at(1, pv))]);
        let sw_ex = sweep(exact.clone(), pv).expect("sweep max");
        assert_eq!(
            (sw_ex.net_withdrawable, sw_ex.max_withdrawable),
            (pmax, pmax)
        );
        assert_eq!(
            amount_plan(&exact, pmax)
                .expect("amount max")
                .max_withdrawable,
            pmax
        );
    }

    async fn seam_wallet(entries: &[(u8, u64, u64)], populate_pool: bool) -> PlatformAddressWallet {
        let mut sdk = dash_sdk::Sdk::new_mock();
        let query: BTreeSet<_> = entries.iter().map(|&(b, _, _)| p2pkh(b)).collect();
        let resp: AddressInfos = entries
            .iter()
            .map(|&(b, chain, _)| (p2pkh(b), Some(addr_info(p2pkh(b), 1, chain))))
            .collect();
        sdk.mock()
            .expect_fetch_many::<PlatformAddress, AddressInfo, _, AddressInfos>(query, Some(resp))
            .await
            .expect("fetch_many");

        let (mut wm, wid) = wallet_manager_with_empty_wallet();
        let mut pool = empty_platform_pool(0);
        if populate_pool {
            for (idx, &(b, _, _)) in entries.iter().enumerate() {
                pool.insert(pool_entry_for(0, b, idx as u32)).expect("row");
            }
        }
        let mut acct = ManagedPlatformAccount::new(ChildIndex::ZERO, ChildIndex::ZERO, pool, false);
        for &(b, _, cached) in entries {
            acct.set_address_credit_balance(p2pkh_raw(b), cached, None);
        }
        wm.get_wallet_info_mut(&wid)
            .expect("i")
            .core_wallet
            .accounts
            .insert_platform_account(acct);
        platform_address_wallet_in(Arc::new(sdk), Arc::new(RwLock::new(wm)), wid)
    }

    #[tokio::test]
    async fn plan_withdrawal_uses_chain_not_doubled_cache_and_finds_hydrated_candidates_with_empty_pool(
    ) {
        let origin = dpp::dash_to_credits!(0.05);
        let pv = Some(PlatformVersion::latest());
        let w = seam_wallet(
            &[(0x11, 100_000_000, 200_000_000), (0x22, origin, origin)],
            true,
        )
        .await;
        let p = w
            .plan_withdrawal_from_p2pkh(0, None, RATE, pv)
            .await
            .expect("plan");
        assert_eq!(p.inputs.get(&p2pkh(0x11)).copied(), Some(100_000_000));
        assert_eq!(
            p.inputs.get(&p2pkh(0x22)).copied(),
            Some(origin - p.estimated_fee)
        );

        let hyd = seam_wallet(&[(0x33, origin, origin)], false).await;
        let p = hyd
            .plan_withdrawal_from_p2pkh(0, None, RATE, pv)
            .await
            .expect("hydrated");
        assert_eq!(
            p.inputs.get(&p2pkh(0x33)).copied(),
            Some(origin - p.estimated_fee)
        );
    }

    #[tokio::test]
    async fn should_bound_signed_size_respect_pq_limits_and_plan_with_signer() {
        let pv = PlatformVersion::latest();
        let seed = test_seed();
        let book = p2pqkh_book(3);
        let signer = P2pqkhSeedSigner::new(&seed, Network::Testnet, &book);
        let kts: BTreeMap<_, _> = book
            .records()
            .map(|r| (r.address(), r.slot.branch.key_type))
            .collect();
        let inps: BTreeMap<_, _> = kts.keys().map(|a| (*a, DASH)).collect();
        let est = withdrawal_size_with_full_witnesses(&inps, &kts, RATE, pv).expect("sz");
        let with_nonces: BTreeMap<_, _> = inps.iter().map(|(a, c)| (*a, (1, *c))).collect();
        let signed = AddressCreditWithdrawalTransition::try_from_inputs_with_signer(
            with_nonces,
            None,
            vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            RATE,
            Pooling::Never,
            CoreScript::new_p2sh([7; 20]),
            &signer,
            0,
            pv,
        )
        .await
        .expect("signs")
        .serialize_to_bytes()
        .expect("ser")
        .len();
        assert!(est >= signed && est <= signed + 4 * inps.len() + 2);

        // 16 ML-DSA-65 -> 12 fit; mixed 13+1 -> 12 PQ + P2pkh; 16 P2pkh fit; SLH-DSA skipped.
        let bal16 = pq_bals(16);
        let kt16 = ml_dsa_65_map(bal16.keys().copied());
        let reach = reachable_selections(bal16.clone(), &kt16, RATE, pv).expect("sel");
        let most = reach.iter().max_by_key(|(i, _, _)| i.len()).expect("sel");
        assert_eq!(most.0.len(), 12);
        let fee12 = fee_at(12, pv);
        let p =
            plan_withdrawal_of_amount(bal16.clone(), &kt16, most.1 - fee12, RATE, pv).expect("12");
        assert_eq!((p.inputs.len(), p.max_withdrawable), (12, most.1 - fee12));
        assert_out_of_range(
            plan_withdrawal_of_amount(bal16, &kt16, most.1, RATE, pv),
            most.1 - fee12,
        );

        let mut mixed = pq_bals(13);
        mixed.insert(p2pkh(1), DASH / 2);
        let kt_m = ml_dsa_65_map(mixed.keys().copied().filter(PlatformAddress::is_p2pqkh));
        let reach = reachable_selections(mixed, &kt_m, RATE, pv).expect("sel");
        let (best, _, _) = reach.iter().max_by_key(|(_, c, _)| *c).expect("best");
        assert_eq!(best.len(), 13);
        assert_eq!(best.iter().filter(|(a, _)| a.is_p2pqkh()).count(), 12);
        assert_eq!(best.last(), Some(&(p2pkh(1), DASH / 2)));

        let leg: BTreeMap<_, _> = (1..=16).map(|i| (p2pkh(i), DASH)).collect();
        let reach = reachable_selections(leg, &BTreeMap::new(), RATE, pv).expect("sel");
        assert_eq!(reach.iter().map(|(i, _, _)| i.len()).max(), Some(16));

        let slh = p2pqkh(100);
        let mut b_slh: BTreeMap<_, _> = (1..=12).map(|i| (p2pqkh(i), DASH)).collect();
        let mut kt_s = ml_dsa_65_map(b_slh.keys().copied());
        b_slh.insert(slh, DASH + DASH / 10);
        kt_s.insert(slh, KeyType::SLH_DSA_SHA2_128S);
        let eleven: BTreeMap<_, _> = b_slh
            .iter()
            .filter(|(a, _)| **a != p2pqkh(12))
            .map(|(a, b)| (*a, *b))
            .collect();
        let sz = withdrawal_size_with_full_witnesses(&eleven, &kt_s, RATE, pv).expect("sz");
        assert!(validate_state_transition_size(sz as u64, pv).is_err());
        let p = plan_withdrawal_of_amount(b_slh, &kt_s, 11 * DASH + 8 * (DASH / 10), RATE, pv)
            .expect("12");
        assert_eq!(
            (p.inputs.len(), p.max_withdrawable),
            (12, 12 * DASH - fee12)
        );
        assert!(!p.inputs.contains_key(&slh));

        // Full sweep: 12 ok, 13 refused; missing key type errors.
        let pq_sweep = |n: u8| {
            let b = pq_bals(n);
            let k = ml_dsa_65_map(b.keys().copied());
            reserve_withdrawal_fee_on_largest_input(b, &k, RATE, pv)
        };
        assert_eq!(pq_sweep(12).expect("12").inputs.len(), 12);
        let msg = pq_sweep(13).expect_err("13").to_string();
        assert!(msg.contains("13 of its 13 inputs are post-quantum addresses"));
        assert!(msg.contains(&format!(
            "above the limit of {}",
            pv.system_limits.max_state_transition_size
        )));
        let one_pq = BTreeMap::from([(p2pqkh(1), DASH)]);
        let miss = withdrawal_size_with_full_witnesses(&one_pq, &BTreeMap::new(), RATE, pv)
            .expect_err("no kt");
        assert!(miss.to_string().contains("no witness of a known size"));

        // Wallet planning with P2pqkh signer & below-activation refusal.
        let pq_signer = p2pqkh_only_signer();
        let (platform, addrs) = wallet_on_with_p2pqkh(|addrs| {
            let mut sdk = cold_mock_sdk_on_network_at(16);
            answer_funding_first(&mut sdk, addrs, 5 * DASH);
            sdk
        })
        .await;
        let all = platform
            .plan_withdrawal(0, None, RATE, &pq_signer, None)
            .await
            .expect("plan");
        let fee = fee_at(1, platform.sdk.version());
        assert_eq!(all.inputs, BTreeMap::from([(addrs[0], 5 * DASH - fee)]));
        let pre = platform
            .preflight_withdrawal_with_signer(0, RATE, &pq_signer)
            .await
            .expect("pre");
        assert_eq!(pre.inputs, all.inputs);
        assert_eq!(pre.fee_strategy, all.fee_strategy);
        let amt = platform
            .preflight_withdrawal_amount_with_signer(0, 2 * DASH, RATE, &pq_signer)
            .await
            .expect("amt");
        assert_eq!(amt.inputs, BTreeMap::from([(addrs[0], 2 * DASH)]));
        assert_eq!(amt.max_withdrawable, 5 * DASH - fee);

        for (case, sdk, explicit) in cold_sdks_below_p2pqkh_activation() {
            let (p, _) = wallet_on_with_p2pqkh(|_| sdk).await;
            let res = p.plan_withdrawal(0, None, RATE, &pq_signer, explicit).await;
            assert!(
                matches!(&res, Err(PlatformWalletError::AddressOperation(m)) if m == "No funded addresses available for withdrawal"),
                "{case}: {res:?}"
            );
        }
    }

    #[derive(Debug)]
    struct StoresItsPublicKeys;

    #[async_trait::async_trait]
    impl Signer<PlatformAddress> for StoresItsPublicKeys {
        async fn sign(&self, _: &PlatformAddress, _: &[u8]) -> Result<BinaryData, ProtocolError> {
            Ok(BinaryData::new(vec![1; 65]))
        }

        async fn sign_create_witness(
            &self,
            _: &PlatformAddress,
            _: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            let mut ph = AddressWitness::unsigned_placeholder(&p2pqkh(1), Some(KeyType::ML_DSA_65))
                .expect("ph");
            if let AddressWitness::P2pqkh {
                ref mut store_public_key,
                ..
            } = ph
            {
                *store_public_key = true;
            }
            Ok(ph)
        }

        fn can_sign_with(&self, address: &PlatformAddress) -> bool {
            address.is_p2pqkh()
        }
    }

    #[tokio::test]
    async fn should_refuse_an_automatic_withdrawal_whose_signer_stores_a_public_key() {
        let (platform, _) = wallet_on_with_p2pqkh(|addrs| {
            let mut sdk = cold_mock_sdk_on_network_at(16);
            answer_funding_first(&mut sdk, addrs, 5 * DASH);
            answer_funding_first(&mut sdk, &addrs[..1], 5 * DASH);
            sdk
        })
        .await;
        let err = platform
            .withdraw(
                0,
                InputSelection::Auto,
                CoreScript::new_p2pkh([7; 20]),
                RATE,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                None,
                &StoresItsPublicKeys,
            )
            .await
            .expect_err("stored key refused");
        assert_eq!(err.payment_delivery(), PaymentDelivery::NotSent);
        assert!(err
            .to_string()
            .contains("asked Platform to store an input's public key"));
    }
}
