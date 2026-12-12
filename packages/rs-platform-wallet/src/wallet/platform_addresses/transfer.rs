use std::cmp::Reverse;
use std::collections::BTreeMap;

use dash_sdk::platform::transition::transfer_address_funds::TransferAddressFunds;
use dpp::address_funds::{AddressFundsFeeStrategy, AddressFundsFeeStrategyStep, PlatformAddress};
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::identity::KeyType;
use dpp::prelude::AddressNonce;
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
use dpp::state_transition::validate_state_transition_size;
use dpp::version::PlatformVersion;

use super::selection::{
    build_auto_select_candidates, enforce_max_address_inputs, placeholder_witnesses,
    require_non_empty_inputs, smallest_selection_that_fits, AutoSelectCandidates,
};
pub use super::InputSelection;
use super::{checked_sum_credits, saturating_sum_credits};
use crate::error::promote_address_nonce_error_or_sdk;
use crate::wallet::PlatformAddressWallet;
use crate::{PlatformAddressChangeSet, PlatformWalletError};

const REDUCE_OUTPUT_FEE_SAFETY_MULTIPLE: Credits = 3;

/// Address-keyed step in a fee strategy, lowered to [`AddressFundsFeeStrategyStep`] against the
/// final canonical `BTreeMap` inputs and outputs.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FeeStrategyStepByAddress {
    DeductFromInputAddress(PlatformAddress),
    ReduceOutputAddress(PlatformAddress),
}

/// Address-keyed analogue of [`AddressFundsFeeStrategy`] used by
/// [`PlatformAddressWallet::transfer_with_change_address`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FeeStrategyByAddress(pub Vec<FeeStrategyStepByAddress>);

/// Errors lowering [`FeeStrategyByAddress`] to [`AddressFundsFeeStrategy`].
#[derive(Debug, thiserror::Error)]
pub enum FeeStrategyResolveError {
    #[error("DeductFromInputAddress: address {0:?} not present in inputs map")]
    InputAddressNotFound(PlatformAddress),
    #[error("ReduceOutputAddress: address {0:?} not present in outputs map")]
    OutputAddressNotFound(PlatformAddress),
    #[error("{kind} index {index} exceeds u16::MAX (BTreeMap holds > 65535 entries)")]
    IndexOverflow { kind: &'static str, index: usize },
}

impl From<FeeStrategyResolveError> for PlatformWalletError {
    fn from(e: FeeStrategyResolveError) -> Self {
        PlatformWalletError::AddressOperation(e.to_string())
    }
}

impl FeeStrategyByAddress {
    pub fn new() -> Self {
        Self(Vec::new())
    }

    pub fn deduct_from_input(addr: PlatformAddress) -> Self {
        Self(vec![FeeStrategyStepByAddress::DeductFromInputAddress(addr)])
    }

    pub fn reduce_output(addr: PlatformAddress) -> Self {
        Self(vec![FeeStrategyStepByAddress::ReduceOutputAddress(addr)])
    }

    /// Lower to consensus-indexed [`AddressFundsFeeStrategy`] against the final maps.
    pub fn to_indexed<V>(
        &self,
        inputs: &BTreeMap<PlatformAddress, V>,
        outputs: &BTreeMap<PlatformAddress, Credits>,
    ) -> Result<AddressFundsFeeStrategy, FeeStrategyResolveError> {
        self.0
            .iter()
            .map(|step| step.to_indexed(inputs, outputs))
            .collect()
    }
}

impl FeeStrategyStepByAddress {
    pub fn to_indexed<V>(
        &self,
        inputs: &BTreeMap<PlatformAddress, V>,
        outputs: &BTreeMap<PlatformAddress, Credits>,
    ) -> Result<AddressFundsFeeStrategyStep, FeeStrategyResolveError> {
        let index_of = |pos: usize, kind: &'static str| {
            u16::try_from(pos)
                .map_err(|_| FeeStrategyResolveError::IndexOverflow { kind, index: pos })
        };
        match self {
            Self::DeductFromInputAddress(addr) => {
                let pos = inputs
                    .keys()
                    .position(|k| k == addr)
                    .ok_or(FeeStrategyResolveError::InputAddressNotFound(*addr))?;
                Ok(AddressFundsFeeStrategyStep::DeductFromInput(index_of(
                    pos, "input",
                )?))
            }
            Self::ReduceOutputAddress(addr) => {
                let pos = outputs
                    .keys()
                    .position(|k| k == addr)
                    .ok_or(FeeStrategyResolveError::OutputAddressNotFound(*addr))?;
                Ok(AddressFundsFeeStrategyStep::ReduceOutput(index_of(
                    pos, "output",
                )?))
            }
        }
    }
}

impl PlatformAddressWallet {
    /// Transfer credits between platform addresses (`Σ inputs == Σ outputs`).
    ///
    /// Supports `Explicit`, `ExplicitWithNonces`, and `Auto` (`[DeductFromInput(0)]` or
    /// `[ReduceOutput(0)]` only). Rejects `AutoForAmount` with `InvalidParameter`.
    pub async fn transfer<S: Signer<PlatformAddress> + Send + Sync>(
        &self,
        account_index: u32,
        input_selection: InputSelection,
        outputs: BTreeMap<PlatformAddress, Credits>,
        fee_strategy: AddressFundsFeeStrategy,
        platform_version: Option<&PlatformVersion>,
        address_signer: &S,
    ) -> Result<PlatformAddressChangeSet, PlatformWalletError> {
        if outputs.is_empty() {
            return Err(PlatformWalletError::AddressOperation(
                "Transfer requires at least one output address".to_string(),
            ));
        }

        let (address_infos, proof_height) = match input_selection {
            InputSelection::Explicit(inputs) => {
                require_non_empty_inputs(&inputs, "Transfer")?;
                self.sdk
                    .transfer_address_funds(inputs, outputs, fee_strategy, address_signer, None)
                    .await
                    .map_err(promote_address_nonce_error_or_sdk)?
            }
            InputSelection::ExplicitWithNonces(inputs) => {
                require_non_empty_inputs(&inputs, "Transfer")?;
                self.sdk
                    .transfer_address_funds_with_nonce(
                        inputs,
                        outputs,
                        fee_strategy,
                        address_signer,
                        None,
                    )
                    .await
                    .map_err(promote_address_nonce_error_or_sdk)?
            }
            InputSelection::AutoForAmount(_) => {
                return Err(amount_selection_is_withdrawal_only());
            }
            InputSelection::Auto => {
                if !matches!(
                    fee_strategy.as_slice(),
                    [AddressFundsFeeStrategyStep::DeductFromInput(0)]
                        | [AddressFundsFeeStrategyStep::ReduceOutput(0)]
                ) {
                    return Err(PlatformWalletError::AddressOperation(
                        "InputSelection::Auto supports fee_strategy = [DeductFromInput(0)] \
                         or [ReduceOutput(0)]; for other strategies use InputSelection::Explicit"
                            .to_string(),
                    ));
                }
                let inputs = self
                    .auto_select_inputs(
                        account_index,
                        &outputs,
                        &fee_strategy,
                        address_signer,
                        platform_version,
                    )
                    .await?;
                self.sdk
                    .transfer_address_funds(inputs, outputs, fee_strategy, address_signer, None)
                    .await
                    .map_err(promote_address_nonce_error_or_sdk)?
            }
        };

        Ok(self
            .reconcile_address_infos(&address_infos, proof_height, "address transfer")
            .await)
    }

    /// Transfer credits with an address-keyed [`FeeStrategyByAddress`] and optional explicit change
    /// output absorbing `Σ inputs − Σ user_outputs`. Requires `Explicit` or `ExplicitWithNonces`.
    #[allow(clippy::too_many_arguments)]
    pub async fn transfer_with_change_address<S: Signer<PlatformAddress> + Send + Sync>(
        &self,
        account_index: u32,
        input_selection: InputSelection,
        user_outputs: BTreeMap<PlatformAddress, Credits>,
        output_change_address: Option<PlatformAddress>,
        fee_strategy: FeeStrategyByAddress,
        platform_version: Option<&PlatformVersion>,
        address_signer: &S,
    ) -> Result<PlatformAddressChangeSet, PlatformWalletError> {
        if fee_strategy.0.is_empty() {
            return Err(PlatformWalletError::AddressOperation(
                "fee_strategy must contain at least one step".to_string(),
            ));
        }

        let inputs_for_resolve: BTreeMap<PlatformAddress, Credits> = match &input_selection {
            InputSelection::Explicit(inputs) => inputs.clone(),
            InputSelection::ExplicitWithNonces(inputs) => inputs
                .iter()
                .map(|(addr, (_nonce, credits))| (*addr, *credits))
                .collect(),
            InputSelection::AutoForAmount(_) => return Err(amount_selection_is_withdrawal_only()),
            InputSelection::Auto => {
                return Err(PlatformWalletError::AddressOperation(
                    "transfer_with_change_address requires InputSelection::Explicit or \
                     ExplicitWithNonces — the auto-selector trims inputs to a covering \
                     prefix and has no concept of a residual to route to a change address; \
                     address-keyed fee strategy also needs the inputs map known up-front. \
                     Use `transfer` for Auto selection."
                        .to_string(),
                ));
            }
        };

        let version = platform_version.unwrap_or_else(|| self.sdk.version());
        let final_outputs = match output_change_address {
            Some(change_addr) => {
                validate_change_address(&change_addr, &user_outputs, inputs_for_resolve.keys())?;
                let input_sum = checked_sum_credits(inputs_for_resolve.values().copied())?;
                augment_outputs_with_change(user_outputs, change_addr, input_sum, version)?
            }
            None => user_outputs,
        };

        let indexed_fee_strategy = fee_strategy.to_indexed(&inputs_for_resolve, &final_outputs)?;

        for step in &indexed_fee_strategy {
            if let AddressFundsFeeStrategyStep::ReduceOutput(idx) = *step {
                let target = final_outputs
                    .values()
                    .nth(idx as usize)
                    .copied()
                    .unwrap_or(0);
                let estimated_fee = AddressFundsTransferTransition::estimate_min_fee(
                    inputs_for_resolve.len(),
                    final_outputs.len(),
                    version,
                );
                if target < estimated_fee {
                    return Err(PlatformWalletError::AddressOperation(format!(
                        "ReduceOutput target at index {} ({} credits) cannot absorb \
                         estimated fee ({} credits); raise that output or switch to \
                         DeductFromInput-based fee strategy",
                        idx, target, estimated_fee,
                    )));
                }
                warn_if_reduce_output_below_safety_band(idx, target, estimated_fee);
            }
        }

        self.transfer(
            account_index,
            input_selection,
            final_outputs,
            indexed_fee_strategy,
            platform_version,
            address_signer,
        )
        .await
    }

    async fn auto_select_inputs<S: Signer<PlatformAddress>>(
        &self,
        account_index: u32,
        outputs: &BTreeMap<PlatformAddress, Credits>,
        fee_strategy: &[AddressFundsFeeStrategyStep],
        address_signer: &S,
        explicit_version: Option<&PlatformVersion>,
    ) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
        let total_output = saturating_sum_credits(outputs.values().copied());
        let (candidates, p2pqkh_key_types, platform_version) = self
            .auto_select_candidates(account_index, outputs, address_signer, explicit_version)
            .await?;
        select_auto_inputs_within_limits(
            candidates,
            outputs,
            total_output,
            fee_strategy,
            &p2pqkh_key_types,
            platform_version,
        )
    }

    /// Automatically select inputs for an address-funded identity create under `[DeductFromInput(0)]`
    /// respecting both input count and signed transition size caps.
    pub(crate) async fn auto_select_identity_funding_inputs<S: Signer<PlatformAddress>>(
        &self,
        account_index: u32,
        amount: Credits,
        excluded: &BTreeMap<PlatformAddress, Credits>,
        fee_for_inputs: impl Fn(usize) -> Credits,
        create_size: impl Fn(
            &BTreeMap<PlatformAddress, Credits>,
            &BTreeMap<PlatformAddress, KeyType>,
        ) -> Result<usize, PlatformWalletError>,
        address_signer: &S,
    ) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
        let (candidates, p2pqkh_key_types, platform_version) = self
            .auto_select_candidates(account_index, excluded, address_signer, None)
            .await?;
        select_identity_funding_inputs_within_limits(
            candidates,
            amount,
            fee_for_inputs,
            |selected| create_size(selected, &p2pqkh_key_types),
            &p2pqkh_key_types,
            platform_version,
        )
    }

    async fn auto_select_candidates<'v, S: Signer<PlatformAddress>>(
        &self,
        account_index: u32,
        outputs: &BTreeMap<PlatformAddress, Credits>,
        address_signer: &S,
        explicit_version: Option<&'v PlatformVersion>,
    ) -> Result<
        (
            AutoSelectCandidates,
            BTreeMap<PlatformAddress, KeyType>,
            &'v PlatformVersion,
        ),
        PlatformWalletError,
    > {
        let (candidate_addresses, p2pqkh_key_types) = self
            .spendable_candidate_addresses(account_index, address_signer, explicit_version)
            .await?;
        let platform_version = explicit_version.unwrap_or_else(|| self.sdk.version());
        let min_input_amount = platform_version
            .dpp
            .state_transitions
            .address_funds
            .min_input_amount;
        let lookup_limit = platform_version.drive_abci.query.max_returned_elements as usize;
        let address_balances = self
            .fetch_authoritative_balances(candidate_addresses, lookup_limit)
            .await?;
        let candidates = build_auto_select_candidates(
            address_balances.iter().copied(),
            outputs,
            min_input_amount,
        );
        if candidates.is_empty() {
            if let Some(err) = detect_no_selectable_inputs(
                address_balances.iter().copied(),
                outputs,
                min_input_amount,
            ) {
                return Err(err);
            }
        }
        Ok((candidates, p2pqkh_key_types, platform_version))
    }

    fn estimate_fee_for_inputs(
        input_count: usize,
        output_count: usize,
        fee_strategy: &[AddressFundsFeeStrategyStep],
        outputs: &BTreeMap<PlatformAddress, Credits>,
        platform_version: &PlatformVersion,
    ) -> Credits {
        let mut remaining_fee = AddressFundsTransferTransition::estimate_min_fee(
            input_count,
            output_count,
            platform_version,
        );
        let output_amounts: Vec<Credits> = outputs.values().copied().collect();
        for step in fee_strategy {
            if remaining_fee == 0 {
                break;
            }
            match step {
                AddressFundsFeeStrategyStep::ReduceOutput(index) => {
                    if let Some(&amount) = output_amounts.get(*index as usize) {
                        remaining_fee -= remaining_fee.min(amount);
                    }
                }
                AddressFundsFeeStrategyStep::DeductFromInput(_) => break,
            }
        }
        remaining_fee
    }
}

fn warn_if_reduce_output_below_safety_band(
    target_index: u16,
    target_amount: Credits,
    estimated_fee: Credits,
) {
    let safe_threshold = estimated_fee.saturating_mul(REDUCE_OUTPUT_FEE_SAFETY_MULTIPLE);
    if target_amount < safe_threshold {
        tracing::warn!(
            target_index,
            target_amount,
            estimated_fee,
            safety_multiple = REDUCE_OUTPUT_FEE_SAFETY_MULTIPLE,
            tracking_issue = "platform#3040",
            "[ReduceOutput] target ({target_amount} credits) is within {REDUCE_OUTPUT_FEE_SAFETY_MULTIPLE}x \
             of static estimated fee ({estimated_fee} credits); chain-time fee may exceed estimate"
        );
    }
}

fn amount_selection_is_withdrawal_only() -> PlatformWalletError {
    PlatformWalletError::InvalidParameter(
        "InputSelection::AutoForAmount is for withdrawals; a transfer takes its amount \
         from the outputs, so use InputSelection::Auto"
            .to_string(),
    )
}

fn select_auto_inputs_within_limits(
    candidates: AutoSelectCandidates,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    total_output: Credits,
    fee_strategy: &[AddressFundsFeeStrategyStep],
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    platform_version: &PlatformVersion,
) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
    let select = |candidates: AutoSelectCandidates| {
        let selection = match fee_strategy {
            [AddressFundsFeeStrategyStep::DeductFromInput(0)] => select_inputs_deduct_from_input(
                candidates,
                outputs,
                total_output,
                fee_strategy,
                platform_version,
            ),
            [AddressFundsFeeStrategyStep::ReduceOutput(0)] => select_inputs_reduce_output(
                candidates,
                outputs,
                total_output,
                fee_strategy,
                platform_version,
            ),
            _ => Err(PlatformWalletError::AddressOperation(
                "auto_select_inputs supports fee_strategy = [DeductFromInput(0)] \
                 or [ReduceOutput(0)]; other shapes must use InputSelection::Explicit"
                    .to_string(),
            )),
        };
        selection.and_then(|selected| {
            enforce_max_address_inputs(&selected, platform_version).map(|()| selected)
        })
    };
    let size_of = |selected: &BTreeMap<PlatformAddress, Credits>| {
        selected_transfer_size(
            selected,
            outputs,
            fee_strategy,
            p2pqkh_key_types,
            platform_version,
        )
    };

    let preferred = select(candidates.clone())?;
    let too_large = match transfer_size_refusal(&preferred, size_of(&preferred)?, platform_version)
    {
        None => return Ok(preferred),
        Some(refusal) => refusal,
    };
    let first_input_pays_the_fee = matches!(
        fee_strategy,
        [AddressFundsFeeStrategyStep::DeductFromInput(0)]
    );
    smallest_selection_that_fits(
        &candidates,
        total_output,
        first_input_pays_the_fee,
        p2pqkh_key_types,
        select,
        size_of,
        platform_version,
    )?
    .ok_or(too_large)
}

fn transfer_size_with_full_witnesses(
    inputs: &BTreeMap<PlatformAddress, Credits>,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    fee_strategy: &[AddressFundsFeeStrategyStep],
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    platform_version: &PlatformVersion,
) -> Result<Option<usize>, PlatformWalletError> {
    let Some(input_witnesses) = placeholder_witnesses(inputs, p2pqkh_key_types) else {
        return Ok(None);
    };
    AddressFundsTransferTransition::from_inputs_with_witnesses(
        inputs
            .iter()
            .map(|(address, credits)| (*address, (AddressNonce::MAX, *credits)))
            .collect(),
        outputs.clone(),
        fee_strategy.to_vec(),
        input_witnesses,
        0,
        platform_version,
    )
    .and_then(|transition| transition.serialize_to_bytes())
    .map(|bytes| Some(bytes.len()))
    .map_err(|e| {
        PlatformWalletError::AddressOperation(format!(
            "could not work out the size of the transfer: {e}"
        ))
    })
}

fn selected_transfer_size(
    selected: &BTreeMap<PlatformAddress, Credits>,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    fee_strategy: &[AddressFundsFeeStrategyStep],
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    platform_version: &PlatformVersion,
) -> Result<usize, PlatformWalletError> {
    transfer_size_with_full_witnesses(
        selected,
        outputs,
        fee_strategy,
        p2pqkh_key_types,
        platform_version,
    )?
    .ok_or_else(|| {
        PlatformWalletError::AddressOperation(
            "Internal selection error: a selected input has no witness of a known size".to_string(),
        )
    })
}

fn transfer_size_refusal(
    selected: &BTreeMap<PlatformAddress, Credits>,
    size: usize,
    platform_version: &PlatformVersion,
) -> Option<PlatformWalletError> {
    let too_large = validate_state_transition_size(size as u64, platform_version).err()?;
    let post_quantum = selected.keys().filter(|a| a.is_p2pqkh()).count();
    Some(PlatformWalletError::AddressOperation(format!(
        "The addresses needed to cover this transfer make a transition of {} bytes, \
         above the limit of {}: {post_quantum} of its {} inputs are post-quantum \
         addresses, whose witnesses are several kilobytes each. Consolidate funds onto \
         fewer addresses, or send a smaller amount.",
        too_large.actual_size_bytes(),
        too_large.max_size_bytes(),
        selected.len(),
    )))
}

fn detect_no_selectable_inputs<I>(
    address_balances: I,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    min_input_amount: Credits,
) -> Option<PlatformWalletError>
where
    I: IntoIterator<Item = (PlatformAddress, Credits)>,
{
    let mut funded_outputs = Vec::new();
    let mut sub_min_count: usize = 0;
    let mut sub_min_aggregate: Credits = 0;
    for (addr, balance) in address_balances {
        if balance >= min_input_amount {
            if outputs.contains_key(&addr) {
                funded_outputs.push(addr);
            }
        } else if balance > 0 {
            sub_min_count = sub_min_count.saturating_add(1);
            sub_min_aggregate = sub_min_aggregate.saturating_add(balance);
        }
    }
    if !funded_outputs.is_empty() {
        return Some(PlatformWalletError::OnlyOutputAddressesFunded {
            funded_outputs,
            sub_min_count,
            sub_min_aggregate,
            min_input_amount,
        });
    }
    if sub_min_count > 0 {
        return Some(PlatformWalletError::OnlyDustInputs {
            sub_min_count,
            sub_min_aggregate,
            min_input_amount,
        });
    }
    None
}

fn select_inputs_deduct_from_input(
    candidates: AutoSelectCandidates,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    total_output: Credits,
    fee_strategy: &[AddressFundsFeeStrategyStep],
    platform_version: &PlatformVersion,
) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
    if !matches!(
        fee_strategy,
        [AddressFundsFeeStrategyStep::DeductFromInput(0)]
    ) {
        return Err(PlatformWalletError::AddressOperation(
            "select_inputs_deduct_from_input only supports fee_strategy = \
             [DeductFromInput(0)]; this is an internal helper — use \
             InputSelection::Explicit with PlatformAddressWallet::transfer for \
             other fee-strategy shapes"
                .to_string(),
        ));
    }
    let output_count = outputs.len();
    select_inputs_paying_the_fee_from_the_first_input(
        candidates,
        total_output,
        |input_count| {
            PlatformAddressWallet::estimate_fee_for_inputs(
                input_count,
                output_count,
                fee_strategy,
                outputs,
                platform_version,
            )
        },
        platform_version,
    )
}

fn require_min_transfer_amount(
    total_output: Credits,
    min_input_amount: Credits,
) -> Result<(), PlatformWalletError> {
    if total_output < min_input_amount {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Transfer amount {} is below the protocol minimum input amount {}; \
             a transfer cannot be split across inputs in a way that satisfies \
             the per-input minimum",
            total_output, min_input_amount,
        )));
    }
    Ok(())
}

/// Select inputs consuming `total_output` while keeping `>= fee_for_inputs(n)` remaining on the
/// lex-smallest (`DeductFromInput(0)`) input and `>= min_input_amount` on every input.
pub(crate) fn select_inputs_paying_the_fee_from_the_first_input(
    mut candidates: AutoSelectCandidates,
    total_output: Credits,
    fee_for_inputs: impl Fn(usize) -> Credits,
    platform_version: &PlatformVersion,
) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
    candidates.sort_by_key(|candidate| Reverse(candidate.1));
    let min_input_amount = platform_version
        .dpp
        .state_transitions
        .address_funds
        .min_input_amount;
    require_min_transfer_amount(total_output, min_input_amount)?;

    let mut prefix: AutoSelectCandidates = Vec::new();
    let mut accumulated: Credits = 0;
    let mut last_estimated_fee: Credits = 0;
    let mut feasible: Option<(PlatformAddress, Credits, Credits)> = None;

    for (address, balance) in candidates {
        prefix.push((address, balance));
        accumulated = accumulated.saturating_add(balance);
        let estimated_fee = fee_for_inputs(prefix.len());
        last_estimated_fee = estimated_fee;
        if accumulated < total_output.saturating_add(estimated_fee) {
            continue;
        }
        let Some(&(fee_target_addr, fee_target_balance)) =
            prefix.iter().min_by_key(|(addr, _)| *addr)
        else {
            continue;
        };
        let fee_target_max = fee_target_balance.saturating_sub(estimated_fee);
        let other_total = accumulated.saturating_sub(fee_target_balance);
        let fee_target_min = min_input_amount.max(total_output.saturating_sub(other_total));
        if fee_target_min <= fee_target_max {
            feasible = Some((fee_target_addr, fee_target_balance, fee_target_min));
            break;
        }
    }

    let Some((fee_target_addr, fee_target_balance, fee_target_min)) = feasible else {
        let required_total = total_output.saturating_add(last_estimated_fee);
        if accumulated < required_total {
            return Err(PlatformWalletError::AddressOperation(format!(
                "Insufficient balance: available {} credits, required {} \
                 (outputs {} + estimated fee {}; [DeductFromInput(0)])",
                accumulated, required_total, total_output, last_estimated_fee,
            )));
        }
        return Err(PlatformWalletError::AddressOperation(format!(
            "Cannot satisfy fee headroom: no covering prefix of the available inputs \
             leaves the lex-smallest entry with ≥ estimated fee {} of remaining balance \
             after consumption. Consider providing more inputs or using a different \
             fee strategy.",
            last_estimated_fee,
        )));
    };

    let mut selected = BTreeMap::new();
    let mut remaining = total_output.saturating_sub(fee_target_min);
    for &(addr, bal) in &prefix {
        if addr == fee_target_addr || remaining == 0 {
            continue;
        }
        let tentative = bal.min(remaining);
        if tentative == 0 {
            continue;
        }
        if tentative >= min_input_amount {
            selected.insert(addr, tentative);
        }
        remaining = remaining.saturating_sub(tentative);
    }

    let estimated_fee = fee_for_inputs(selected.len() + 1);
    let other_total: Credits = selected.values().copied().sum();
    let fee_target_consumed = min_input_amount.max(total_output.saturating_sub(other_total));
    let fee_target_max = fee_target_balance.saturating_sub(estimated_fee);
    if fee_target_consumed > fee_target_max {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Cannot satisfy fee headroom after Phase-4 fee recompute: fee-target \
             {fee_target_addr} would consume {fee_target_consumed} (balance \
             {fee_target_balance}, max {fee_target_max} after fee {estimated_fee})",
        )));
    }
    selected.insert(fee_target_addr, fee_target_consumed);

    let inputs_sum: Credits = selected.values().copied().sum();
    if inputs_sum != total_output {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Internal selection error: Σ inputs ({inputs_sum}) != Σ outputs ({total_output})"
        )));
    }
    if selected.keys().next().copied() != Some(fee_target_addr) {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Internal selection error: fee target {fee_target_addr} is not the BTreeMap \
             index-0 (lex-smallest) entry; first entry is {:?}",
            selected.keys().next().map(|a| a.to_string()),
        )));
    }
    if fee_target_balance.saturating_sub(fee_target_consumed) < estimated_fee {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Internal selection error: fee target {fee_target_addr} retains {} after \
             consumption, below estimated fee {estimated_fee}",
            fee_target_balance.saturating_sub(fee_target_consumed),
        )));
    }
    Ok(selected)
}

/// Select inputs for an address-funded identity create under `[DeductFromInput(0)]`, trying each
/// candidate as the fee-paying first input when the preferred prefix's lowest address cannot pay.
pub(crate) fn select_identity_funding_inputs(
    candidates: AutoSelectCandidates,
    amount: Credits,
    fee_for_inputs: impl Fn(usize) -> Credits,
    platform_version: &PlatformVersion,
) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
    let select = |candidates: AutoSelectCandidates| {
        select_inputs_paying_the_fee_from_the_first_input(
            candidates,
            amount,
            &fee_for_inputs,
            platform_version,
        )
        .and_then(|selected| {
            enforce_max_address_inputs(&selected, platform_version).map(|()| selected)
        })
    };
    let refusal = match select(candidates.clone()) {
        Ok(selected) => return Ok(selected),
        Err(refusal) => refusal,
    };
    let mut best: Option<BTreeMap<PlatformAddress, Credits>> = None;
    for (first, _) in &candidates {
        let beside: AutoSelectCandidates = candidates
            .iter()
            .filter(|(address, _)| address >= first)
            .copied()
            .collect();
        if let Ok(selected) = select(beside) {
            if best.as_ref().is_none_or(|b| selected.len() < b.len()) {
                best = Some(selected);
            }
        }
    }
    best.ok_or(refusal)
}

/// [`select_identity_funding_inputs`] additionally enforcing `max_state_transition_size` via
/// [`smallest_selection_that_fits`].
pub(crate) fn select_identity_funding_inputs_within_limits(
    candidates: AutoSelectCandidates,
    amount: Credits,
    fee_for_inputs: impl Fn(usize) -> Credits,
    create_size: impl Fn(&BTreeMap<PlatformAddress, Credits>) -> Result<usize, PlatformWalletError>,
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    platform_version: &PlatformVersion,
) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
    let preferred = select_identity_funding_inputs(
        candidates.clone(),
        amount,
        &fee_for_inputs,
        platform_version,
    )?;
    let size = create_size(&preferred)?;
    let Err(too_large) = validate_state_transition_size(size as u64, platform_version) else {
        return Ok(preferred);
    };
    let post_quantum = preferred.keys().filter(|a| a.is_p2pqkh()).count();
    let refusal = PlatformWalletError::AddressOperation(format!(
        "The addresses needed to fund this identity make a registration of {} bytes, above \
         the limit of {}: {post_quantum} of its {} inputs are post-quantum addresses, whose \
         witnesses are several kilobytes each, beside the identity's keys and their proofs of \
         possession, and no other choice of addresses covers the amount and fits. The size is \
         an estimate with each input's full witness: naming the inputs yourself (explicit \
         inputs) takes addresses whose witnesses are smaller, for example ones whose public key \
         Platform already stores. Consolidate funds onto fewer addresses, or fund the identity \
         with a smaller amount.",
        too_large.actual_size_bytes(),
        too_large.max_size_bytes(),
        preferred.len(),
    ));
    let select = |candidates: AutoSelectCandidates| {
        select_inputs_paying_the_fee_from_the_first_input(
            candidates,
            amount,
            &fee_for_inputs,
            platform_version,
        )
        .and_then(|selected| {
            enforce_max_address_inputs(&selected, platform_version).map(|()| selected)
        })
    };
    smallest_selection_that_fits(
        &candidates,
        amount,
        true,
        p2pqkh_key_types,
        select,
        create_size,
        platform_version,
    )?
    .ok_or(refusal)
}

fn select_inputs_reduce_output(
    mut candidates: AutoSelectCandidates,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    total_output: Credits,
    fee_strategy: &[AddressFundsFeeStrategyStep],
    platform_version: &PlatformVersion,
) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
    candidates.sort_by_key(|candidate| Reverse(candidate.1));
    if !matches!(fee_strategy, [AddressFundsFeeStrategyStep::ReduceOutput(0)]) {
        return Err(PlatformWalletError::AddressOperation(
            "select_inputs_reduce_output only supports fee_strategy = \
             [ReduceOutput(0)]; this is an internal helper — use \
             InputSelection::Explicit with PlatformAddressWallet::transfer for \
             other fee-strategy shapes"
                .to_string(),
        ));
    }

    let min_input_amount = platform_version
        .dpp
        .state_transitions
        .address_funds
        .min_input_amount;
    require_min_transfer_amount(total_output, min_input_amount)?;

    let mut prefix: AutoSelectCandidates = Vec::new();
    let mut accumulated: Credits = 0;
    for (address, balance) in candidates {
        prefix.push((address, balance));
        accumulated = accumulated.saturating_add(balance);
        if accumulated >= total_output {
            break;
        }
    }
    if accumulated < total_output {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Insufficient balance: available {} credits, required {} \
             (outputs sum; [ReduceOutput(0)] absorbs the fee from output 0)",
            accumulated, total_output,
        )));
    }
    if let Some((bad_addr, bad_balance)) = prefix
        .iter()
        .find(|(_, balance)| *balance < min_input_amount)
    {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Candidate {bad_addr} has balance {bad_balance} below \
             min_input_amount {min_input_amount}; callers must pre-filter via \
             build_auto_select_candidates before invoking the selector",
        )));
    }

    let mut selected = BTreeMap::new();
    let surplus = accumulated - total_output;
    let last_index = prefix.len() - 1;
    for (i, &(addr, balance)) in prefix.iter().enumerate() {
        let consumed = if i == last_index {
            balance.saturating_sub(surplus)
        } else {
            balance
        };
        selected.insert(addr, consumed);
    }

    let last_addr = prefix[last_index].0;
    let last_consumed = selected.get(&last_addr).copied().unwrap_or(0);
    if last_consumed < min_input_amount && prefix.len() > 1 {
        let shift = min_input_amount - last_consumed;
        let donor_threshold = min_input_amount.saturating_add(shift);
        let mut donors: Vec<&(PlatformAddress, Credits)> = prefix
            .iter()
            .filter(|(addr, _)| *addr != last_addr)
            .collect();
        donors.sort_by_key(|c| Reverse(c.1));
        let Some(donor_addr) = donors
            .into_iter()
            .find(|(_, balance)| *balance >= donor_threshold)
            .map(|(addr, _)| *addr)
        else {
            return Err(PlatformWalletError::AddressOperation(format!(
                "Cannot satisfy per-input minimum: trimming the last input to \
                 {} (below {}) and no peer has ≥ {} of headroom to redistribute",
                last_consumed, min_input_amount, donor_threshold,
            )));
        };
        let donor_consumed = selected.get(&donor_addr).copied().unwrap_or(0);
        selected.insert(donor_addr, donor_consumed.saturating_sub(shift));
        selected.insert(last_addr, last_consumed.saturating_add(shift));
    }

    let estimated_fee = PlatformAddressWallet::estimate_fee_for_inputs(
        selected.len(),
        outputs.len(),
        fee_strategy,
        outputs,
        platform_version,
    );
    let output_0 = outputs.values().next().copied().unwrap_or(0);
    if output_0 < estimated_fee {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Output 0 ({} credits) cannot absorb estimated fee ({} credits) \
             under [ReduceOutput(0)]; raise output 0 or use a different fee strategy",
            output_0, estimated_fee,
        )));
    }
    warn_if_reduce_output_below_safety_band(0, output_0, estimated_fee);

    let inputs_sum: Credits = selected.values().copied().sum();
    if inputs_sum != total_output {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Internal selection error: Σ inputs ({inputs_sum}) != Σ outputs ({total_output})"
        )));
    }
    Ok(selected)
}

fn validate_change_address<'a, I>(
    change_addr: &PlatformAddress,
    user_outputs: &BTreeMap<PlatformAddress, Credits>,
    inputs: I,
) -> Result<(), PlatformWalletError>
where
    I: IntoIterator<Item = &'a PlatformAddress>,
{
    if user_outputs.contains_key(change_addr) {
        return Err(PlatformWalletError::AddressOperation(format!(
            "output_change_address {change_addr:?} already appears in user_outputs; \
             refusing to silently merge a change-output amount into a caller-declared \
             output. Pick a fresh change_addr.",
        )));
    }
    if inputs.into_iter().any(|addr| addr == change_addr) {
        return Err(PlatformWalletError::AddressOperation(format!(
            "output_change_address {change_addr:?} also appears in the input map; \
             the protocol rejects transitions where the same address is both input \
             and output. Pick a fresh change_addr.",
        )));
    }
    Ok(())
}

fn augment_outputs_with_change(
    mut user_outputs: BTreeMap<PlatformAddress, Credits>,
    change_addr: PlatformAddress,
    input_sum: Credits,
    platform_version: &PlatformVersion,
) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
    validate_change_address(&change_addr, &user_outputs, std::iter::empty())?;
    let user_output_sum = saturating_sum_credits(user_outputs.values().copied());
    if input_sum <= user_output_sum {
        return Err(PlatformWalletError::AddressOperation(format!(
            "output_change_address: Some(_) requires Σ inputs ({input_sum}) > \
             Σ user_outputs ({user_output_sum}); no surplus to route as change. \
             Drop output_change_address or grow the input map.",
        )));
    }
    let change_amount = input_sum.saturating_sub(user_output_sum);
    let min_output_amount = platform_version
        .dpp
        .state_transitions
        .address_funds
        .min_output_amount;
    if change_amount < min_output_amount {
        return Err(PlatformWalletError::ChangeBelowMinimumOutput {
            change_amount,
            min_output_amount,
        });
    }
    user_outputs.insert(change_addr, change_amount);
    Ok(user_outputs)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use dpp::address_funds::fee_strategy::deduct_fee_from_inputs_and_outputs::deduct_fee_from_outputs_or_remaining_balance_of_inputs;
    use dpp::address_funds::AddressWitness;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::{Identity, IdentityPublicKey};
    use dpp::state_transition::address_funds_transfer_transition::methods::AddressFundsTransferTransitionMethodsV0;
    use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
    use dpp::state_transition::identity_create_from_addresses_transition::methods::IdentityCreateFromAddressesTransitionMethodsV0;
    use dpp::state_transition::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
    use dpp::state_transition::StateTransitionStructureValidation;
    use dpp::version::feature_initial_protocol_versions::POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION;
    use dpp::version::LATEST_PLATFORM_VERSION;
    use key_wallet::Network;
    use simple_signer::signer::SimpleSigner;

    use super::*;
    use crate::test_support::cold_mock_sdk_on_network_at;
    use crate::test_support::doubles::StubPlatformSigner;
    use crate::wallet::identity::network::{
        identity_create_size_for_inputs, identity_funding_fee_for_inputs, new_identity_keys,
    };
    use crate::wallet::platform_addresses::p2pqkh::signer::P2pqkhSeedSigner;
    use crate::wallet::platform_addresses::selection::{
        auto_select_candidate_addresses, candidates_by_witness_kind, counts_per_kind,
        explicit_version_is_below, p2pqkh_addresses_of_account, p2pqkh_candidates_since,
    };
    use crate::wallet::platform_addresses::test_harness::{
        answer_funding_first, assert_addr_op_err, build_short_circuit_wallet,
        cold_sdks_below_p2pqkh_activation, funds_at, ml_dsa_65_map, null_platform_signer, p2pkh,
        p2pqkh, p2pqkh_book, p2pqkh_only_signer, test_seed, wallet_on_with_p2pqkh,
    };
    use crate::wallet::platform_addresses::{
        address_lookup_batches, P2pqkhAddressBranch, WithP2pqkhSigner, DEFAULT_P2PQKH_KEY_TYPE,
    };

    const DASH: Credits = 100_000_000_000;
    const DEDUCT: [AddressFundsFeeStrategyStep; 1] =
        [AddressFundsFeeStrategyStep::DeductFromInput(0)];
    const REDUCE: [AddressFundsFeeStrategyStep; 1] = [AddressFundsFeeStrategyStep::ReduceOutput(0)];

    fn out1(target: PlatformAddress, amt: Credits) -> BTreeMap<PlatformAddress, Credits> {
        BTreeMap::from([(target, amt)])
    }

    fn assert_valid_tx(
        sel: &BTreeMap<PlatformAddress, Credits>,
        outputs: &BTreeMap<PlatformAddress, Credits>,
        fee_strategy: &[AddressFundsFeeStrategyStep],
        pv: &PlatformVersion,
    ) {
        let tx = AddressFundsTransferTransitionV0 {
            inputs: sel.iter().map(|(a, amt)| (*a, (0u32, *amt))).collect(),
            outputs: outputs.clone(),
            fee_strategy: fee_strategy.to_vec(),
            user_fee_increase: 0,
            input_witnesses: vec![
                AddressWitness::P2pkh {
                    signature: vec![0u8; 65].into(),
                };
                sel.len()
            ],
        };
        let res = tx.validate_structure(pv);
        assert!(
            res.is_valid(),
            "validate_structure failed: {:?}",
            res.errors
        );
    }

    fn run_sel(
        cands: AutoSelectCandidates,
        target: PlatformAddress,
        amt: Credits,
        deduct: bool,
    ) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
        let pv = LATEST_PLATFORM_VERSION;
        let outs = out1(target, amt);
        let (fee, res) = if deduct {
            (
                &DEDUCT[..],
                select_inputs_deduct_from_input(cands, &outs, amt, &DEDUCT, pv),
            )
        } else {
            (
                &REDUCE[..],
                select_inputs_reduce_output(cands, &outs, amt, &REDUCE, pv),
            )
        };
        if let Ok(ref sel) = res {
            assert_valid_tx(sel, &outs, fee, pv);
        }
        res
    }

    fn run_deduct(
        c: AutoSelectCandidates,
        t: PlatformAddress,
        a: Credits,
    ) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
        run_sel(c, t, a, true)
    }

    fn run_reduce(
        c: AutoSelectCandidates,
        t: PlatformAddress,
        a: Credits,
    ) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
        run_sel(c, t, a, false)
    }

    fn new_identitys_keys() -> Vec<IdentityPublicKey> {
        let pv = LATEST_PLATFORM_VERSION.protocol_version;
        new_identity_keys(&[0x5A; 64], Network::Testnet, 0, pv)
            .expect("keys")
            .keys
            .into_iter()
            .map(|k| k.key)
            .collect()
    }

    fn assert_first_pays(
        sel: &BTreeMap<PlatformAddress, Credits>,
        bals: &[(PlatformAddress, Credits)],
        amount: Credits,
        fee: Credits,
    ) {
        assert_eq!(sel.values().sum::<Credits>(), amount);
        let (first, used) = sel.iter().next().expect("input");
        let bal = bals.iter().find(|(a, _)| a == first).expect("cand").1;
        assert!(bal - used >= fee, "{first} keeps {} < {fee}", bal - used);
    }

    fn enforce_tx_size(
        sel: &BTreeMap<PlatformAddress, Credits>,
        outs: &BTreeMap<PlatformAddress, Credits>,
        fee: &[AddressFundsFeeStrategyStep],
        kt: &BTreeMap<PlatformAddress, KeyType>,
        pv: &PlatformVersion,
    ) -> Result<(), PlatformWalletError> {
        let sz = selected_transfer_size(sel, outs, fee, kt, pv)?;
        transfer_size_refusal(sel, sz, pv).map_or(Ok(()), Err)
    }

    #[allow(clippy::type_complexity)]
    fn transfer_of(
        addrs: impl Iterator<Item = PlatformAddress>,
        n: usize,
    ) -> (
        BTreeMap<PlatformAddress, Credits>,
        BTreeMap<PlatformAddress, Credits>,
    ) {
        let inputs: BTreeMap<_, _> = addrs.take(n).map(|a| (a, DASH)).collect();
        let total = DASH * inputs.len() as u64;
        (inputs, out1(p2pqkh(0xEE), total))
    }

    #[test]
    fn deduct_from_input_selection_and_validation() {
        let pv = LATEST_PLATFORM_VERSION;
        let min_in = pv.dpp.state_transitions.address_funds.min_input_amount;
        let (a, b, c) = (p2pkh(0x01), p2pkh(0x02), p2pkh(0x03));

        assert_eq!(
            run_deduct(vec![(p2pkh(0x11), 100_000_000)], p2pqkh(0x22), 10_000_000).expect("s"),
            BTreeMap::from([(p2pkh(0x11), 10_000_000)])
        );
        let c_hi = vec![(p2pkh(0xFE), 100_000_000), (a, 5_000_000)];
        assert_eq!(
            run_deduct(c_hi, p2pqkh(0xCC), 30_000_000).expect("largest"),
            BTreeMap::from([(p2pkh(0xFE), 30_000_000)])
        );

        let buggy = BTreeMap::from([(a, (0u32, 0u64)), (b, (0u32, 40_000_000u64))]);
        let res = deduct_fee_from_outputs_or_remaining_balance_of_inputs(
            buggy,
            out1(p2pqkh(0xCC), 30_000_000),
            &DEDUCT.to_vec(),
            1_000_000,
            pv,
        )
        .expect("deduct");
        assert!(!res.fee_fully_covered);
        let c_fix = vec![(a, 20_000_000), (b, 50_000_000)];
        assert_eq!(
            run_deduct(c_fix, p2pqkh(0xCC), 30_000_000).expect("fixed"),
            BTreeMap::from([(b, 30_000_000)])
        );

        let c_fold = vec![(a, 10_000_000), (b, 80_000), (c, 2_000_000)];
        let sel = run_deduct(c_fold, p2pqkh(0x99), 4_000_000).expect("fold");
        assert!(sel.len() == 2 && !sel.contains_key(&b));
        assert!(sel.values().all(|&v| v >= min_in) && sel.values().sum::<Credits>() == 4_000_000);

        let errs: &[(AutoSelectCandidates, Credits, &str)] = &[
            (
                vec![(a, 6_000_000), (p2pkh(0xA0), 35_000_000)],
                30_000_000,
                "Cannot satisfy fee headroom",
            ),
            (vec![], 1_000_000, "Insufficient balance"),
            (
                vec![(p2pkh(0x10), 100_000_000)],
                min_in - 1,
                "below the protocol minimum input amount",
            ),
        ];
        for (cands, amt, needle) in errs {
            assert_addr_op_err(run_deduct(cands.clone(), p2pkh(0x99), *amt), needle);
        }
    }

    #[test]
    fn reduce_output_candidates_cap_and_diagnostics() {
        let pv = LATEST_PLATFORM_VERSION;
        let min_in = pv.dpp.state_transitions.address_funds.min_input_amount;
        let max_in = pv.dpp.state_transitions.max_address_inputs as usize;

        assert_eq!(
            run_reduce(vec![(p2pkh(0x11), 100_000_000)], p2pqkh(0x22), 10_000_000).expect("ok"),
            BTreeMap::from([(p2pkh(0x11), 10_000_000)])
        );
        let lift_amt = 109_000_000 + min_in - 90_000;
        let c_lift = vec![(p2pkh(0xA1), 109_000_000), (p2pkh(0xB2), min_in)];
        let sel = run_reduce(c_lift, p2pqkh(0x99), lift_amt).expect("lift");
        assert_eq!(sel[&p2pkh(0xB2)], min_in);
        assert_eq!(sel[&p2pkh(0xA1)], 109_000_000 - 90_000);

        let two_min = vec![(p2pkh(0x01), min_in), (p2pkh(0x02), min_in)];
        assert_addr_op_err(
            run_reduce(two_min.clone(), p2pkh(0x99), min_in + min_in / 10),
            "Cannot satisfy per-input minimum",
        );
        assert_addr_op_err(
            run_reduce(two_min, p2pkh(0x99), min_in * 3),
            "Insufficient balance",
        );

        let bals = vec![(p2pkh(0xA1), min_in * 3), (p2pkh(0xB2), min_in / 2)];
        let out_a1 = out1(p2pkh(0xA1), min_in);
        assert!(build_auto_select_candidates(bals.clone(), &out_a1, min_in).is_empty());
        assert_eq!(
            build_auto_select_candidates(bals, &BTreeMap::new(), min_in),
            vec![(p2pkh(0xA1), min_in * 3)]
        );

        let cap_map = |n| (0..n).map(|i| (p2pkh(i as u8), 1_000_000)).collect();
        assert_addr_op_err(
            enforce_max_address_inputs(&cap_map(max_in + 1), pv),
            "at most",
        );
        enforce_max_address_inputs(&cap_map(max_in), pv).expect("at cap");

        let (a_out, a_dust) = (p2pkh(0xC3), p2pkh(0xD4));
        let outs = out1(a_out, min_in);
        assert!(matches!(
            detect_no_selectable_inputs([(a_out, min_in * 5)], &outs, min_in),
            Some(PlatformWalletError::OnlyOutputAddressesFunded { funded_outputs, sub_min_count: 0, .. })
                if funded_outputs == vec![a_out]
        ));
        assert!(matches!(
            detect_no_selectable_inputs([(a_dust, min_in / 3)], &BTreeMap::new(), min_in),
            Some(PlatformWalletError::OnlyDustInputs { sub_min_count: 1, sub_min_aggregate, .. })
                if sub_min_aggregate == min_in / 3
        ));
        assert!(matches!(
            detect_no_selectable_inputs([(a_out, min_in * 5), (a_dust, min_in / 3)], &outs, min_in),
            Some(PlatformWalletError::OnlyOutputAddressesFunded {
                sub_min_count: 1,
                ..
            })
        ));
        assert!(detect_no_selectable_inputs([(a_out, 0), (a_dust, 0)], &outs, min_in).is_none());
    }

    #[test]
    fn change_address_augmentation_and_fee_strategy_by_address() {
        let pv = LATEST_PLATFORM_VERSION;
        let min_out = pv.dpp.state_transitions.address_funds.min_output_amount;
        let (t, ch, inp) = (p2pkh(0x22), p2pkh(0x33), p2pkh(0xBB));

        let aug = augment_outputs_with_change(out1(t, 5_000_000), ch, 60_000_000, pv).expect("a");
        assert_eq!(aug, BTreeMap::from([(t, 5_000_000), (ch, 55_000_000)]));
        assert_addr_op_err(
            augment_outputs_with_change(out1(t, 5_000_000), t, 60_000_000, pv),
            "already appears in user_outputs",
        );
        assert_addr_op_err(
            augment_outputs_with_change(out1(t, 60_000_000), ch, 60_000_000, pv),
            "no surplus",
        );
        assert!(matches!(
            augment_outputs_with_change(out1(t, 5_000_000), ch, 5_000_000 + min_out - 1, pv),
            Err(PlatformWalletError::ChangeBelowMinimumOutput { change_amount, min_output_amount })
                if change_amount == min_out - 1 && min_output_amount == min_out
        ));

        let outs = out1(t, 5_000_000);
        assert!(validate_change_address(&t, &outs, [&inp]).is_err());
        assert!(validate_change_address(&inp, &outs, [&inp]).is_err());
        validate_change_address(&ch, &outs, [&inp]).expect("fresh");

        let (a, b, c) = (p2pkh(0x01), p2pkh(0x02), p2pkh(0x03));
        let three_out = BTreeMap::from([(a, 50), (b, 100), (c, 200)]);
        let three_in = BTreeMap::from([(p2pkh(0x10), 10u64), (p2pkh(0x20), 20), (p2pkh(0x30), 30)]);
        for (addr, idx) in [(a, 0u16), (b, 1), (c, 2)] {
            let s = FeeStrategyByAddress::reduce_output(addr)
                .to_indexed(&three_in, &three_out)
                .expect("o");
            assert_eq!(s, vec![AddressFundsFeeStrategyStep::ReduceOutput(idx)]);
        }
        for (addr, idx) in [(p2pkh(0x10), 0u16), (p2pkh(0x20), 1), (p2pkh(0x30), 2)] {
            let s = FeeStrategyByAddress::deduct_from_input(addr)
                .to_indexed(&three_in, &three_out)
                .expect("o");
            assert_eq!(s, vec![AddressFundsFeeStrategyStep::DeductFromInput(idx)]);
        }
        let multi = FeeStrategyByAddress(vec![
            FeeStrategyStepByAddress::DeductFromInputAddress(p2pkh(0x20)),
            FeeStrategyStepByAddress::ReduceOutputAddress(c),
        ]);
        assert_eq!(
            multi.to_indexed(&three_in, &three_out).expect("multi"),
            vec![
                AddressFundsFeeStrategyStep::DeductFromInput(1),
                AddressFundsFeeStrategyStep::ReduceOutput(2),
            ]
        );
        assert!(matches!(
            FeeStrategyByAddress::deduct_from_input(p2pkh(0xFF)).to_indexed(&three_in, &three_out),
            Err(FeeStrategyResolveError::InputAddressNotFound(x)) if x == p2pkh(0xFF)
        ));
        assert!(matches!(
            FeeStrategyByAddress::reduce_output(p2pkh(0xFF)).to_indexed(&three_in, &three_out),
            Err(FeeStrategyResolveError::OutputAddressNotFound(x)) if x == p2pkh(0xFF)
        ));
    }

    #[tokio::test]
    async fn short_circuit_rejections_for_transfer_and_wrapper() {
        let wallet = build_short_circuit_wallet();
        let signer = null_platform_signer();
        let target = p2pkh(0x77);
        let outputs = out1(target, 10_000_000);
        let strat = FeeStrategyByAddress::reduce_output(target);
        for (sel, outs, change, needle) in [
            (
                InputSelection::Auto,
                outputs.clone(),
                Some(p2pkh(0x88)),
                "InputSelection::Explicit",
            ),
            (
                InputSelection::Explicit(BTreeMap::from([(p2pkh(0x11), 100_000)])),
                out1(target, 100_000),
                None,
                "cannot absorb estimated fee",
            ),
        ] {
            let res = wallet
                .transfer_with_change_address(0, sel, outs, change, strat.clone(), None, &signer)
                .await;
            assert_addr_op_err(res, needle);
        }
        let r2 = wallet
            .transfer(
                0,
                InputSelection::AutoForAmount(10_000_000),
                outputs,
                DEDUCT.to_vec(),
                None,
                &signer,
            )
            .await;
        assert!(matches!(r2, Err(PlatformWalletError::InvalidParameter(_))));
    }

    #[test]
    fn identity_funding_size_fee_increase_and_paying_input_search() {
        let pv = LATEST_PLATFORM_VERSION;
        let keys = new_identitys_keys();
        let fee_at = |inc| {
            identity_funding_fee_for_inputs(&keys, false, inc, pv.protocol_version).expect("f")
        };
        let fee_for = fee_at(0);
        let create_size = identity_create_size_for_inputs(&keys, None, 0);
        let limit = pv.system_limits.max_state_transition_size as usize;

        let pq_cands = |n: u8| {
            let addrs: Vec<_> = (1..=n).map(p2pqkh).collect();
            let kt = ml_dsa_65_map(addrs.iter().copied());
            let c: AutoSelectCandidates = addrs.into_iter().map(|a| (a, 1_000_000_000)).collect();
            (c, kt)
        };
        // 9 ML-DSA-65 + 1 P2PKH exceeds limit on preferred 9 PQ, falls back to 8 PQ + P2PKH.
        let (mut cands, kt9) = pq_cands(9);
        cands.push((p2pkh(1), 990_000_000));
        let amount = 8_500_000_000;
        let pref = select_identity_funding_inputs(cands.clone(), amount, &fee_for, pv).expect("p");
        assert!(create_size(&pref, &kt9).expect("sz") > limit);
        let sel = select_identity_funding_inputs_within_limits(
            cands.clone(),
            amount,
            &fee_for,
            |s| create_size(s, &kt9),
            &kt9,
            pv,
        )
        .expect("fits");
        assert!(sel.contains_key(&p2pkh(1)) && create_size(&sel, &kt9).expect("sz") <= limit);
        assert_first_pays(&sel, &cands, amount, fee_for(sel.len()));

        // 10 ML-DSA-65 only: refused naming registration size & limit.
        let (c10, kt10) = pq_cands(10);
        let res = select_identity_funding_inputs_within_limits(
            c10,
            9_500_000_000,
            &fee_for,
            |s| create_size(s, &kt10),
            &kt10,
            pv,
        );
        assert_addr_op_err(res, "registration of");

        // Fee increase, multi-input fee retention, paying-first-input fallback, and refusal.
        let (f0, f2000) = (fee_for(1), fee_at(2_000)(1));
        assert!(f2000 > f0);
        let one = vec![(p2pkh(1), DASH + f0)];
        assert!(select_identity_funding_inputs(one.clone(), DASH, fee_at(0), pv).is_ok());
        assert!(select_identity_funding_inputs(one, DASH, fee_at(2_000), pv).is_err());
        let raised = vec![(p2pkh(1), DASH + f2000)];
        let sel =
            select_identity_funding_inputs(raised.clone(), DASH, fee_at(2_000), pv).expect("r");
        assert_first_pays(&sel, &raised, DASH, f2000);

        let b2 = vec![(p2pkh(1), DASH), (p2pkh(2), DASH)];
        let fee_fn = |n: usize| 30_000_000 + n as Credits * 500_000;
        let sel = select_identity_funding_inputs(b2.clone(), 3 * DASH / 2, fee_fn, pv).expect("s");
        assert_eq!(sel.len(), 2);
        assert_first_pays(&sel, &b2, 3 * DASH / 2, fee_fn(2));

        let fee = 7 * DASH / 10;
        let b3 = vec![
            (p2pkh(1), 3 * DASH / 5),
            (p2pkh(2), 2 * DASH),
            (p2pkh(3), 11 * DASH / 20),
        ];
        assert!(select_inputs_paying_the_fee_from_the_first_input(
            b3.clone(),
            3 * DASH / 2,
            |_| fee,
            pv
        )
        .is_err());
        let sel = select_identity_funding_inputs(b3.clone(), 3 * DASH / 2, |_| fee, pv).expect("s");
        assert_eq!(sel.keys().next(), Some(&p2pkh(2)));
        assert_first_pays(&sel, &b3, 3 * DASH / 2, fee);
        assert_addr_op_err(
            select_identity_funding_inputs(b2, 2 * DASH, |_| 30_000_000, pv),
            "",
        );
    }

    #[tokio::test]
    async fn size_estimates_upper_bound_actual_signed_transfer_and_identity_create() {
        let book = p2pqkh_book(3);
        let seed = test_seed();
        let addr_signer = P2pqkhSeedSigner::new(&seed, Network::Testnet, &book);
        let key_types: BTreeMap<_, _> = p2pqkh_addresses_of_account(&book, 0).into_iter().collect();
        let (inputs, outputs) = transfer_of(key_types.keys().copied(), 3);
        let pv = PlatformVersion::latest();
        let with_nonces: BTreeMap<_, _> = inputs.iter().map(|(a, c)| (*a, (1, *c))).collect();

        let est = transfer_size_with_full_witnesses(&inputs, &outputs, &REDUCE, &key_types, pv)
            .expect("ser")
            .expect("known");
        let signed = AddressFundsTransferTransition::try_from_inputs_with_signer(
            with_nonces.clone(),
            outputs,
            REDUCE.to_vec(),
            &addr_signer,
            0,
            pv,
        )
        .await
        .expect("sign")
        .serialize_to_bytes()
        .expect("ser")
        .len();
        assert!(est >= signed && est <= signed + 4 * inputs.len());
        assert!(signed > 3 * 5_261 && signed < 3 * 5_400);

        let keys = new_identity_keys(&seed, Network::Testnet, 0, pv.protocol_version)
            .expect("k")
            .keys;
        let mut id_signer = SimpleSigner::default();
        for k in &keys {
            let raw = <[u8; 32]>::try_from(k.private_key.as_slice()).expect("32b");
            id_signer.add_identity_public_key(k.key.clone(), raw);
        }
        let identity = Identity::V0(IdentityV0 {
            id: Default::default(),
            public_keys: keys.iter().map(|k| (k.key.id(), k.key.clone())).collect(),
            balance: 0,
            revision: 0,
        });
        let out = Some((p2pqkh(0xEE), DASH / 10));
        let est_id = identity_create_size_for_inputs(identity.public_keys().values(), out, 7)(
            &inputs, &key_types,
        )
        .expect("sz");
        let signed_id = IdentityCreateFromAddressesTransition::try_from_inputs_with_signer(
            &identity,
            with_nonces,
            out,
            DEDUCT.to_vec(),
            &id_signer,
            &addr_signer,
            7,
            pv,
        )
        .await
        .expect("sign id")
        .serialize_to_bytes()
        .expect("ser id")
        .len();
        assert!(est_id >= signed_id && est_id <= signed_id + 4 * inputs.len());
        assert!(signed_id > 7 * 5_261 && signed_id < 7 * 5_400);
    }

    #[test]
    fn size_limits_key_type_witnesses_unknown_inputs_and_candidate_rules() {
        let pv = PlatformVersion::latest();
        let pq: Vec<_> = (1..=16).map(p2pqkh).collect();
        let legacy: Vec<_> = (1..=16).map(p2pkh).collect();
        let ml_kt = ml_dsa_65_map(pq.iter().copied());
        let slh_kt: BTreeMap<_, _> = pq
            .iter()
            .map(|a| (*a, KeyType::SLH_DSA_SHA2_128S))
            .collect();

        // Table-driven size boundary checks across ML-DSA-65, P2PKH, mixed, and SLH-DSA.
        let mixed: Vec<_> = legacy
            .iter()
            .take(4)
            .chain(pq.iter().take(12))
            .copied()
            .collect();
        for (addrs, n, kt, should_fit) in [
            (&pq, 12usize, &ml_kt, true),
            (&pq, 13, &ml_kt, false),
            (&legacy, 16, &ml_kt, true),
            (&mixed, 16, &ml_kt, true),
            (&pq, 8, &slh_kt, true),
            (&pq, 9, &slh_kt, false),
        ] {
            let (inp, out) = transfer_of(addrs.iter().copied(), n);
            let res = enforce_tx_size(&inp, &out, &REDUCE, kt, pv);
            assert_eq!(res.is_ok(), should_fit, "n={n}");
            if !should_fit && n == 13 {
                let msg = res.expect_err("err").to_string();
                assert!(msg.contains("13 of its 13 inputs are post-quantum addresses"));
            }
        }

        let out5 = out1(p2pqkh(0xEE), 5);
        for bad in [
            p2pqkh(1),
            PlatformAddress::P2sh([1; 20]),
            PlatformAddress::P2pqsh([1; 32]),
        ] {
            let inp = BTreeMap::from([(bad, 5)]);
            assert_eq!(
                transfer_size_with_full_witnesses(&inp, &out5, &[], &BTreeMap::new(), pv)
                    .expect("o"),
                None
            );
            assert!(enforce_tx_size(&inp, &out5, &[], &BTreeMap::new(), pv).is_err());
        }

        let mut b = p2pqkh_book(3);
        let recs: Vec<_> = b.records().collect();
        b.apply_proven(&recs[0].hash, funds_at(700, 0, 9));
        b.apply_proven(&recs[1].hash, funds_at(0, 0, 9));
        b.insert_derived(
            P2pqkhAddressBranch::new(1, DEFAULT_P2PQKH_KEY_TYPE).slot(0),
            [0x77; 32],
        )
        .expect("ins");
        assert_eq!(p2pqkh_addresses_of_account(&b, 0).len(), 3);
        assert_eq!(
            p2pqkh_addresses_of_account(&b, 1),
            vec![(p2pqkh(0x77), DEFAULT_P2PQKH_KEY_TYPE)]
        );

        let pq0 = p2pqkh_addresses_of_account(&b, 0);
        let leg: BTreeSet<_> = [p2pkh(1), p2pkh(2)].into();
        let (c, kt) =
            auto_select_candidate_addresses(leg.clone(), pq0.clone(), &null_platform_signer());
        assert_eq!((c, kt.len()), (leg.clone(), 0));

        let seed_signer = P2pqkhSeedSigner::new(&test_seed(), Network::Testnet, &b);
        let (c, kt) = auto_select_candidate_addresses(leg.clone(), pq0.clone(), &seed_signer);
        assert_eq!((c.len(), kt.len()), (3, 3));

        let p2pkh2 = StubPlatformSigner::accepting().with_filter(|a| *a == p2pkh(2));
        let both = WithP2pqkhSigner {
            p2pqkh: &seed_signer,
            other: &p2pkh2,
        };
        let (c, _) = auto_select_candidate_addresses(leg, pq0.clone(), &both);
        assert!(c.len() == 4 && c.contains(&p2pkh(2)) && !c.contains(&p2pkh(1)));

        let earlier = P2pqkhSeedSigner::new(&test_seed(), Network::Testnet, &p2pqkh_book(2));
        assert_eq!(
            auto_select_candidate_addresses(BTreeSet::new(), pq0, &earlier)
                .1
                .len(),
            2
        );
    }

    fn sel_within(
        cands: AutoSelectCandidates,
        amt: Credits,
        fee: &[AddressFundsFeeStrategyStep],
        kt: &BTreeMap<PlatformAddress, KeyType>,
    ) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
        let outs = out1(p2pqkh(0xEE), amt);
        select_auto_inputs_within_limits(cands, &outs, amt, fee, kt, PlatformVersion::latest())
    }

    #[test]
    fn witness_kind_subset_search_batches_and_version_helpers() {
        let pv = PlatformVersion::latest();
        let pq: Vec<_> = (1..=13).map(p2pqkh).collect();
        let kt = ml_dsa_65_map(pq.iter().copied());

        // 13 ML-DSA-65 + 1 P2PKH picks 12 ML + P2PKH; without P2PKH refuses.
        let mut cands: AutoSelectCandidates = pq.iter().map(|a| (*a, DASH)).collect();
        cands.push((p2pkh(1), DASH / 10 * 9));
        let amt = DASH / 10 * 128;
        let sel = sel_within(cands.clone(), amt, &REDUCE, &kt).expect("fit");
        assert!(sel.len() == 13 && sel.contains_key(&p2pkh(1)));
        assert_eq!(sel.values().sum::<Credits>(), amt);
        cands.pop();
        assert_addr_op_err(
            sel_within(cands, amt, &REDUCE, &kt),
            "13 of its 13 inputs are post-quantum addresses",
        );

        // Leaves out SLH-DSA when 12 ML-DSA-65 fit.
        let slh = p2pqkh(100);
        let ml12: Vec<_> = (1..=12).map(p2pqkh).collect();
        let mut c_slh = vec![(slh, DASH / 10 * 11)];
        c_slh.extend(ml12.iter().map(|a| (*a, DASH)));
        let mut kt_slh = ml_dsa_65_map(ml12.iter().copied());
        kt_slh.insert(slh, KeyType::SLH_DSA_SHA2_128S);
        let sel = sel_within(c_slh, DASH / 10 * 118, &REDUCE, &kt_slh).expect("12 ml fit");
        assert_eq!(sel.keys().copied().collect::<Vec<_>>(), ml12);

        // DeductFromInput(0) skips unpayable lowest address; fewest inputs & preferred untouched.
        const M: Credits = 1_000_000;
        let (cannot_pay, pays, small) = (p2pkh(0x01), p2pkh(0x50), p2pkh(0xF0));
        let mut c_ded: AutoSelectCandidates = pq.iter().map(|a| (*a, DASH)).collect();
        c_ded.extend([(pays, 90 * M), (cannot_pay, 10 * M), (small, 9 * M)]);
        let sel = sel_within(c_ded, 12 * DASH + 85 * M, &DEDUCT, &kt).expect("deduct fits");
        assert_eq!(sel.keys().next(), Some(&pays));
        assert!(!sel.contains_key(&cannot_pay) && sel.contains_key(&small));

        let mut c_few: AutoSelectCandidates = pq.iter().map(|a| (*a, DASH)).collect();
        c_few.extend((1..=3).map(|b| (p2pkh(b), DASH)));
        assert_eq!(
            sel_within(c_few, 13 * DASH, &REDUCE, &kt)
                .expect("fewest")
                .len(),
            13
        );

        let c_fit = vec![
            (p2pqkh(1), 3 * DASH),
            (p2pkh(1), 2 * DASH),
            (p2pqkh(2), DASH),
        ];
        let kt_fit = ml_dsa_65_map([p2pqkh(1), p2pqkh(2)]);
        assert_eq!(
            sel_within(c_fit.clone(), 4 * DASH, &REDUCE, &kt_fit).expect("a"),
            run_reduce(c_fit, p2pqkh(0xEE), 4 * DASH).expect("b")
        );

        assert_eq!(counts_per_kind(&[], 16), vec![Vec::<usize>::new()]);
        assert_eq!(counts_per_kind(&[2, 20], 3).len(), 9);
        let kinds = candidates_by_witness_kind(
            vec![
                (p2pqkh(1), 9),
                (p2pkh(1), 8),
                (p2pqkh(2), 7),
                (p2pqkh(3), 6),
                (p2pkh(2), 5),
            ],
            &BTreeMap::from([
                (p2pqkh(1), KeyType::ML_DSA_65),
                (p2pqkh(2), KeyType::SLH_DSA_SHA2_128S),
                (p2pqkh(3), KeyType::ML_DSA_65),
            ]),
        );
        assert_eq!(
            kinds,
            vec![
                vec![(p2pqkh(1), 9), (p2pqkh(3), 6)],
                vec![(p2pkh(1), 8), (p2pkh(2), 5)],
                vec![(p2pqkh(2), 7)],
            ]
        );

        let lim = pv.drive_abci.query.max_returned_elements as usize;
        let addrs: BTreeSet<_> = (0..=lim)
            .map(|i| {
                let mut h = [0u8; 20];
                h[..8].copy_from_slice(&(i as u64).to_be_bytes());
                PlatformAddress::P2pkh(h)
            })
            .collect();
        let batches = address_lookup_batches(addrs.clone(), lim);
        assert_eq!(
            batches.iter().map(BTreeSet::len).collect::<Vec<_>>(),
            vec![lim, 1]
        );
        assert_eq!(
            batches.into_iter().flatten().collect::<BTreeSet<_>>(),
            addrs
        );
        assert!(address_lookup_batches(BTreeSet::new(), lim).is_empty());
        assert_eq!(p2pqkh_candidates_since(&BTreeMap::new()), None);
        assert_eq!(
            p2pqkh_candidates_since(&ml_dsa_65_map([p2pqkh(1), p2pqkh(2)])),
            Some(POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION)
        );
    }

    #[tokio::test]
    async fn cold_sdk_probes_version_and_skips_p2pqkh_below_activation() {
        let (platform, addresses) = wallet_on_with_p2pqkh(|addresses| {
            let mut sdk = cold_mock_sdk_on_network_at(16);
            answer_funding_first(&mut sdk, addresses, 5 * DASH);
            sdk
        })
        .await;
        assert!(
            platform.sdk.version().protocol_version
                < POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION
        );
        let outputs = out1(p2pqkh(0xEE), DASH);
        let sel = platform
            .auto_select_inputs(0, &outputs, &REDUCE, &p2pqkh_only_signer(), None)
            .await
            .expect("selected");
        assert_eq!(sel, BTreeMap::from([(addresses[0], DASH)]));

        let older =
            PlatformVersion::get(POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION - 1)
                .expect("v15");
        for (_, sdk, explicit) in cold_sdks_below_p2pqkh_activation() {
            let (p, _) = wallet_on_with_p2pqkh(|_| sdk).await;
            let err = p
                .auto_select_inputs(0, &outputs, &REDUCE, &p2pqkh_only_signer(), explicit)
                .await
                .expect_err("no candidates");
            assert!(!matches!(err, PlatformWalletError::Sdk(_)));
        }
        assert!(explicit_version_is_below(
            Some(older),
            older.protocol_version + 1
        ));
        assert!(!explicit_version_is_below(
            Some(older),
            older.protocol_version
        ));
        assert!(!explicit_version_is_below(None, u32::MAX));
    }
}
