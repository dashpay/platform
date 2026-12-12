use std::collections::BTreeMap;

use dpp::address_funds::{AddressFundsFeeStrategy, AddressFundsFeeStrategyStep, PlatformAddress};
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
use dpp::version::PlatformVersion;

use crate::error::promote_address_nonce_error_or_sdk;
use crate::wallet::PlatformAddressWallet;
use crate::{PlatformAddressChangeSet, PlatformWalletError};
use dash_sdk::platform::transition::transfer_address_funds::TransferAddressFunds;
use dash_sdk::platform::FetchMany;
use dash_sdk::query_types::AddressInfo;

pub use super::InputSelection;
use super::{checked_sum_credits, saturating_sum_credits};

/// Address-keyed step in a fee strategy. Resolves to an
/// [`AddressFundsFeeStrategyStep`] by looking up the named address in the
/// final inputs / outputs maps that the signer will see.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FeeStrategyStepByAddress {
    /// Deduct fee from the named input address's remaining balance.
    DeductFromInputAddress(PlatformAddress),
    /// Reduce the named output address's credited amount by the fee.
    ReduceOutputAddress(PlatformAddress),
}

/// Address-keyed analogue of [`AddressFundsFeeStrategy`].
///
/// Used by [`PlatformAddressWallet::transfer_with_change_address`] so
/// callers identify the fee-bearing row by address rather than by index
/// into the post-canonicalisation `BTreeMap`. Lowered to the consensus
/// [`AddressFundsFeeStrategy`] inside the wrapper, AFTER augmentation,
/// when the final outputs map is known.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FeeStrategyByAddress(pub Vec<FeeStrategyStepByAddress>);

/// Errors specific to lowering [`FeeStrategyByAddress`] to
/// [`AddressFundsFeeStrategy`]. Folds into
/// [`PlatformWalletError::AddressOperation`].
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

    /// Convenience: target an input address for fee deduction.
    pub fn deduct_from_input(addr: PlatformAddress) -> Self {
        Self(vec![FeeStrategyStepByAddress::DeductFromInputAddress(addr)])
    }

    /// Convenience: target an output address (typically the change output)
    /// for fee reduction.
    pub fn reduce_output(addr: PlatformAddress) -> Self {
        Self(vec![FeeStrategyStepByAddress::ReduceOutputAddress(addr)])
    }

    /// Lower to consensus-indexed [`AddressFundsFeeStrategy`].
    ///
    /// `inputs` and `outputs` MUST be the FINAL maps the signer will use —
    /// i.e. for outputs, the post-`augment_outputs_with_change` map
    /// containing the change row when applicable. Calling this before
    /// augmentation will produce incorrect indexes.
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
        match self {
            FeeStrategyStepByAddress::DeductFromInputAddress(addr) => {
                let pos = inputs
                    .keys()
                    .position(|k| k == addr)
                    .ok_or(FeeStrategyResolveError::InputAddressNotFound(*addr))?;
                let idx =
                    u16::try_from(pos).map_err(|_| FeeStrategyResolveError::IndexOverflow {
                        kind: "input",
                        index: pos,
                    })?;
                Ok(AddressFundsFeeStrategyStep::DeductFromInput(idx))
            }
            FeeStrategyStepByAddress::ReduceOutputAddress(addr) => {
                let pos = outputs
                    .keys()
                    .position(|k| k == addr)
                    .ok_or(FeeStrategyResolveError::OutputAddressNotFound(*addr))?;
                let idx =
                    u16::try_from(pos).map_err(|_| FeeStrategyResolveError::IndexOverflow {
                        kind: "output",
                        index: pos,
                    })?;
                Ok(AddressFundsFeeStrategyStep::ReduceOutput(idx))
            }
        }
    }
}

impl PlatformAddressWallet {
    /// Transfer credits between platform addresses.
    ///
    /// Input addresses can be specified explicitly or selected automatically
    /// from the account via [`InputSelection::Auto`]. When `platform_version`
    /// is `None`, the wallet's SDK version (`self.sdk.version()`) drives fee
    /// estimation and every version-keyed limit (`min_input_amount`,
    /// `max_address_inputs`) during auto-selection — the same source the UI
    /// preflight reads, so the submit gate and the spend path never diverge on
    /// a non-latest-pinned SDK. An explicit `Some(v)` is honored as given.
    ///
    /// `address_signer` produces ECDSA signatures for the input
    /// [`PlatformAddress`]es; the wallet itself holds no key material —
    /// callers supply a seed-backed, hardware, or FFI-trampoline signer.
    ///
    /// # When to use this vs `transfer_with_change_address`
    ///
    /// - `transfer()` — simple entry point with an **indexed**
    ///   [`AddressFundsFeeStrategy`]. Supports all three [`InputSelection`]
    ///   variants. Use when you can supply fee-strategy indices directly
    ///   against the canonical lex-sorted outputs map, or when you want
    ///   auto-selection.
    /// - [`Self::transfer_with_change_address`] — wrapper that takes an
    ///   **address-keyed** [`FeeStrategyByAddress`] and optionally routes
    ///   surplus from explicit inputs to a change output. Use when you want
    ///   to identify the fee-bearing row by address (the wrapper resolves to
    ///   indices after change-augmentation) and/or want the wallet to compute
    ///   the change amount from over-funded explicit inputs. Rejects
    ///   [`InputSelection::Auto`].
    ///
    /// # Invariant: `Σ inputs == Σ outputs`
    ///
    /// The protocol enforces strict equality. Responsibility for satisfying
    /// it depends on `input_selection`:
    ///
    /// - [`InputSelection::Auto`]: the wallet trims selected inputs to match
    ///   the output sum. No work for the caller. Supported fee strategies
    ///   under Auto: `[DeductFromInput(0)]` and `[ReduceOutput(0)]` only.
    /// - [`InputSelection::Explicit`] / [`InputSelection::ExplicitWithNonces`]:
    ///   **caller** must construct the inputs map such that the sum equals
    ///   `Σ outputs`. For automatic surplus routing to a change output, use
    ///   [`Self::transfer_with_change_address`] with
    ///   `output_change_address: Some(_)`.
    ///
    /// # Output order semantics
    ///
    /// Outputs are stored on-chain in `AddressFundsTransferTransitionV0` as a
    /// `BTreeMap<PlatformAddress, Credits>` — keyed by address, iterated in
    /// lexicographic order. This is also the index space resolved by the
    /// fee-strategy `ReduceOutput(i)`: index 0 is the lex-smallest output
    /// address, not the first one supplied by the caller. The parameter type
    /// `BTreeMap` is chosen to make this canonical ordering explicit at the
    /// type signature; duplicate destination addresses are structurally
    /// impossible.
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

        let version = platform_version.unwrap_or_else(|| self.core().sdk.version());

        let (address_infos, proof_height) = match input_selection {
            InputSelection::Explicit(inputs) => {
                if inputs.is_empty() {
                    return Err(PlatformWalletError::AddressOperation(
                        "Transfer requires at least one input address".to_string(),
                    ));
                }
                self.core()
                    .sdk
                    .transfer_address_funds(inputs, outputs, fee_strategy, address_signer, None)
                    .await
                    .map_err(promote_address_nonce_error_or_sdk)?
            }
            InputSelection::ExplicitWithNonces(inputs) => {
                if inputs.is_empty() {
                    return Err(PlatformWalletError::AddressOperation(
                        "Transfer requires at least one input address".to_string(),
                    ));
                }
                self.core()
                    .sdk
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
                    .auto_select_inputs(account_index, &outputs, &fee_strategy, version)
                    .await?;
                self.core()
                    .sdk
                    .transfer_address_funds(inputs, outputs, fee_strategy, address_signer, None)
                    .await
                    .map_err(promote_address_nonce_error_or_sdk)?
            }
        };

        Ok(self
            .reconcile_address_infos(&address_infos, proof_height, "address transfer")
            .await)
    }

    /// Transfer credits with an address-keyed fee strategy and an optional
    /// "change address" override.
    ///
    /// # When to use
    ///
    /// Use this wrapper when you want to identify the fee-bearing row by
    /// [`PlatformAddress`] and/or want the wallet to compute a change output
    /// from over-funded explicit inputs. For [`InputSelection::Auto`] or
    /// index-based fee strategies, use [`Self::transfer`] directly — this
    /// wrapper rejects `Auto` because the auto-selector leaves no surplus
    /// to route as change.
    ///
    /// The fee-bearing row is identified by [`PlatformAddress`] rather than
    /// by index — the wrapper lowers [`FeeStrategyByAddress`] to the
    /// consensus [`AddressFundsFeeStrategy`] AFTER `user_outputs` has been
    /// augmented with the change row, so indexes always resolve against the
    /// final lex-ordered outputs map the signer will see. This eliminates a
    /// class of misrouting bugs where inserting a change address shifts the
    /// post-canonicalisation index of one or more user outputs.
    ///
    /// When `output_change_address` is `Some(change_addr)`, the wrapper adds
    /// a change output absorbing `Σ consumed − Σ user_outputs` so the
    /// `Σ inputs == Σ outputs` invariant holds. When `None`, the user
    /// outputs are forwarded as-is.
    ///
    /// Requires [`InputSelection::Explicit`] or
    /// [`InputSelection::ExplicitWithNonces`] — auto-selection trims inputs
    /// to a covering prefix (no residual to route as change) and
    /// address-keyed lowering needs the inputs map known up front. Callers
    /// who want auto-selection should use [`Self::transfer`] directly.
    ///
    /// Under `DeductFromInputAddress(_)` the caller MUST reserve fee
    /// headroom on the targeted input (i.e. its map value must be strictly
    /// below its on-chain balance by at least the estimated fee); otherwise
    /// the chain rejects the transition with `fee_fully_covered = false`.
    /// Under `ReduceOutputAddress(_)` callers may pass the full balances;
    /// the named output absorbs the fee.
    ///
    /// # Errors
    ///
    /// [`PlatformWalletError::AddressOperation`] when:
    /// - `fee_strategy` is empty,
    /// - [`InputSelection::Auto`] is supplied,
    /// - `change_addr` collides with `user_outputs` or inputs,
    /// - `Σ inputs ≤ Σ user_outputs` (no surplus for change),
    /// - a fee-strategy step names an address not present in the resolved
    ///   inputs / outputs maps.
    #[allow(clippy::too_many_arguments)] // mirrors `transfer` plus the change-address override.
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

        let version = platform_version.unwrap_or_else(|| self.core().sdk.version());

        let final_outputs = match output_change_address {
            Some(change_addr) => {
                validate_change_address(&change_addr, &user_outputs, inputs_for_resolve.keys())?;
                let input_sum = checked_sum_credits(inputs_for_resolve.values().copied())?;
                augment_outputs_with_change(user_outputs, change_addr, input_sum, version)?
            }
            None => user_outputs,
        };

        let indexed_fee_strategy = fee_strategy.to_indexed(&inputs_for_resolve, &final_outputs)?;

        for step in indexed_fee_strategy.iter() {
            if let AddressFundsFeeStrategyStep::ReduceOutput(idx) = step {
                let target = final_outputs
                    .values()
                    .nth(*idx as usize)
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
                const REDUCE_OUTPUT_FEE_SAFETY_MULTIPLE: Credits = 3;
                let safe_threshold =
                    estimated_fee.saturating_mul(REDUCE_OUTPUT_FEE_SAFETY_MULTIPLE);
                if target < safe_threshold {
                    tracing::warn!(
                        target_index = *idx,
                        target_amount = target,
                        estimated_fee,
                        safety_multiple = REDUCE_OUTPUT_FEE_SAFETY_MULTIPLE,
                        tracking_issue = "platform#3040",
                        "[ReduceOutputAddress] target ({} credits) is within {}x of the \
                         static estimated fee ({} credits); chain-time fee may exceed the \
                         static estimate (platform#3040), risking on-chain rejection. \
                         Consider raising the target output or switching to \
                         DeductFromInputAddress.",
                        target,
                        REDUCE_OUTPUT_FEE_SAFETY_MULTIPLE,
                        estimated_fee,
                    );
                }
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

    async fn auto_select_inputs(
        &self,
        account_index: u32,
        outputs: &BTreeMap<PlatformAddress, Credits>,
        fee_strategy: &[AddressFundsFeeStrategyStep],
        platform_version: &PlatformVersion,
    ) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
        let total_output: Credits = saturating_sum_credits(outputs.values().copied());

        let min_input_amount = platform_version
            .dpp
            .state_transitions
            .address_funds
            .min_input_amount;

        let candidate_addresses = self.candidate_address_set(account_index).await?;

        let address_balances: Vec<(PlatformAddress, Credits)> = if candidate_addresses.is_empty() {
            Vec::new()
        } else {
            let on_chain: dash_sdk::query_types::AddressInfos =
                AddressInfo::fetch_many(self.core().sdk.as_ref(), candidate_addresses).await?;
            on_chain
                .into_iter()
                .map(|(address, info)| (address, info.map(|i| i.balance).unwrap_or(0)))
                .collect()
        };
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

        let selected = match fee_strategy {
            [AddressFundsFeeStrategyStep::DeductFromInput(0)] => select_inputs_deduct_from_input(
                candidates,
                outputs,
                total_output,
                fee_strategy,
                platform_version,
            )?,
            [AddressFundsFeeStrategyStep::ReduceOutput(0)] => select_inputs_reduce_output(
                candidates,
                outputs,
                total_output,
                fee_strategy,
                platform_version,
            )?,
            _ => {
                return Err(PlatformWalletError::AddressOperation(
                    "auto_select_inputs supports fee_strategy = [DeductFromInput(0)] \
                     or [ReduceOutput(0)]; other shapes must use InputSelection::Explicit"
                        .to_string(),
                ))
            }
        };

        enforce_max_address_inputs(&selected, platform_version)?;

        Ok(selected)
    }

    /// Simulate the fee strategy to determine how much additional balance
    /// the inputs need beyond the output amounts. Walks the strategy steps
    /// in order and returns the residual fee inputs must cover.
    fn estimate_fee_for_inputs(
        input_count: usize,
        output_count: usize,
        fee_strategy: &[AddressFundsFeeStrategyStep],
        outputs: &BTreeMap<PlatformAddress, Credits>,
        platform_version: &PlatformVersion,
    ) -> Credits {
        let total_fee = AddressFundsTransferTransition::estimate_min_fee(
            input_count,
            output_count,
            platform_version,
        );

        let mut remaining_fee = total_fee;
        let output_amounts: Vec<Credits> = outputs.values().copied().collect();

        for step in fee_strategy {
            if remaining_fee == 0 {
                break;
            }
            match step {
                AddressFundsFeeStrategyStep::ReduceOutput(index) => {
                    if let Some(&amount) = output_amounts.get(*index as usize) {
                        let reduction = remaining_fee.min(amount);
                        remaining_fee -= reduction;
                    }
                }
                AddressFundsFeeStrategyStep::DeductFromInput(_) => {
                    break;
                }
            }
        }

        remaining_fee
    }
}

fn build_auto_select_candidates<I>(
    address_balances: I,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    min_input_amount: Credits,
) -> Vec<(PlatformAddress, Credits)>
where
    I: IntoIterator<Item = (PlatformAddress, Credits)>,
{
    let mut candidates: Vec<(PlatformAddress, Credits)> = address_balances
        .into_iter()
        .filter(|(addr, balance)| *balance >= min_input_amount && !outputs.contains_key(addr))
        .collect();
    candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.1));
    candidates
}

fn enforce_max_address_inputs(
    selected: &BTreeMap<PlatformAddress, Credits>,
    platform_version: &PlatformVersion,
) -> Result<(), PlatformWalletError> {
    let max_address_inputs = platform_version.dpp.state_transitions.max_address_inputs as usize;
    if selected.len() > max_address_inputs {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Too many funded addresses to cover this transfer at once: {} addresses are \
             needed but the protocol allows at most {} inputs per transfer. Consolidate \
             funds onto fewer addresses, or send a smaller amount.",
            selected.len(),
            max_address_inputs
        )));
    }
    Ok(())
}

fn detect_no_selectable_inputs<I>(
    address_balances: I,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    min_input_amount: Credits,
) -> Option<PlatformWalletError>
where
    I: IntoIterator<Item = (PlatformAddress, Credits)>,
{
    let mut funded_outputs: Vec<PlatformAddress> = Vec::new();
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

/// `[DeductFromInput(0)]` selector. Defensively re-sorts `candidates`
/// balance-descending before growing the covering prefix, so test and
/// future direct callers can pass any order without silently picking a
/// larger-than-needed prefix.
fn select_inputs_deduct_from_input(
    mut candidates: Vec<(PlatformAddress, Credits)>,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    total_output: Credits,
    fee_strategy: &[AddressFundsFeeStrategyStep],
    platform_version: &PlatformVersion,
) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
    candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.1));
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
    let min_input_amount = platform_version
        .dpp
        .state_transitions
        .address_funds
        .min_input_amount;

    if total_output < min_input_amount {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Transfer amount {} is below the protocol minimum input amount {}; \
             a transfer cannot be split across inputs in a way that satisfies \
             the per-input minimum",
            total_output, min_input_amount,
        )));
    }

    let mut prefix: Vec<(PlatformAddress, Credits)> = Vec::new();
    let mut accumulated: Credits = 0;
    let mut last_estimated_fee: Credits = 0;
    let mut feasible: Option<(PlatformAddress, Credits, Credits, Credits)> = None;

    for (address, balance) in candidates {
        prefix.push((address, balance));
        accumulated = accumulated.saturating_add(balance);

        let estimated_fee = PlatformAddressWallet::estimate_fee_for_inputs(
            prefix.len(),
            output_count,
            fee_strategy,
            outputs,
            platform_version,
        );
        last_estimated_fee = estimated_fee;
        let required = total_output.saturating_add(estimated_fee);

        if accumulated < required {
            continue;
        }

        let (fee_target_addr, fee_target_balance) = prefix
            .iter()
            .min_by_key(|(addr, _)| *addr)
            .copied()
            .expect("prefix is non-empty: we just pushed");

        let fee_target_max = fee_target_balance.saturating_sub(estimated_fee);
        let other_total: Credits = accumulated.saturating_sub(fee_target_balance);
        let fee_target_min =
            std::cmp::max(min_input_amount, total_output.saturating_sub(other_total));

        if fee_target_min <= fee_target_max {
            feasible = Some((
                fee_target_addr,
                fee_target_balance,
                fee_target_min,
                estimated_fee,
            ));
            break;
        }
    }

    let Some((fee_target_addr, fee_target_balance, fee_target_min, estimated_fee)) = feasible
    else {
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

    let _ = estimated_fee;
    let mut selected: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();

    let mut remaining = total_output.saturating_sub(fee_target_min);
    for (addr, bal) in prefix.iter() {
        if *addr == fee_target_addr {
            continue;
        }
        if remaining == 0 {
            break;
        }
        let tentative = (*bal).min(remaining);
        if tentative == 0 {
            continue;
        }
        if tentative < min_input_amount {
            // Sub-min residue folds into the fee target via the
            // post-Phase-4 recompute below; do not insert here.
            remaining = remaining.saturating_sub(tentative);
            continue;
        }
        selected.insert(*addr, tentative);
        remaining = remaining.saturating_sub(tentative);
    }

    // QA-004: Phase 1 estimates the fee against `prefix.len()`, but the
    // residue-fold above can leave `selected.len() < prefix.len()`. The
    // headroom recheck below uses the actual selected count's estimated
    // fee — over-estimating would reject feasible selections. If the
    // recomputed fee_target_min still fits within the recomputed
    // fee_target_max, keep going; otherwise we genuinely lack headroom.
    let selected_input_count = selected.len() + 1; // + fee target
    let estimated_fee = PlatformAddressWallet::estimate_fee_for_inputs(
        selected_input_count,
        output_count,
        fee_strategy,
        outputs,
        platform_version,
    );
    let other_total: Credits = selected.values().copied().sum();
    let fee_target_consumed =
        std::cmp::max(min_input_amount, total_output.saturating_sub(other_total));
    let fee_target_max = fee_target_balance.saturating_sub(estimated_fee);
    if fee_target_consumed > fee_target_max {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Cannot satisfy fee headroom after Phase-4 fee recompute: fee-target \
             {fee_target_addr} would consume {fee_target_consumed} (balance \
             {fee_target_balance}, max {fee_target_max} after fee {estimated_fee})",
        )));
    }

    selected.insert(fee_target_addr, fee_target_consumed);

    // Defensive post-checks: a malformed Σ or misaligned fee target ships
    // a guaranteed-rejected transition. These invariants must hold in
    // release builds too, so they're real runtime checks rather than
    // debug_assert! (which compiles out in release).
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

/// `[ReduceOutput(0)]` selector. Output 0 absorbs the fee at chain time, so
/// inputs only need to sum to `total_output` — no fee headroom on inputs.
fn select_inputs_reduce_output(
    mut candidates: Vec<(PlatformAddress, Credits)>,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    total_output: Credits,
    fee_strategy: &[AddressFundsFeeStrategyStep],
    platform_version: &PlatformVersion,
) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
    candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.1));
    if !matches!(fee_strategy, [AddressFundsFeeStrategyStep::ReduceOutput(0)]) {
        return Err(PlatformWalletError::AddressOperation(
            "select_inputs_reduce_output only supports fee_strategy = \
             [ReduceOutput(0)]; this is an internal helper — use \
             InputSelection::Explicit with PlatformAddressWallet::transfer for \
             other fee-strategy shapes"
                .to_string(),
        ));
    }

    let output_count = outputs.len();
    let min_input_amount = platform_version
        .dpp
        .state_transitions
        .address_funds
        .min_input_amount;

    if total_output < min_input_amount {
        return Err(PlatformWalletError::AddressOperation(format!(
            "Transfer amount {} is below the protocol minimum input amount {}; \
             a transfer cannot be split across inputs in a way that satisfies \
             the per-input minimum",
            total_output, min_input_amount,
        )));
    }

    let mut prefix: Vec<(PlatformAddress, Credits)> = Vec::new();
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

    let mut selected: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
    let surplus = accumulated - total_output;
    let last_index = prefix.len() - 1;
    for (i, (addr, balance)) in prefix.iter().enumerate() {
        let consumed = if i == last_index {
            balance.saturating_sub(surplus)
        } else {
            *balance
        };
        selected.insert(*addr, consumed);
    }

    // Donor must keep ≥ `min_input_amount` itself, so its balance must reach
    // `min_input_amount + shift`. Pick the largest peer first — that is the
    // peer most likely to retain enough headroom after donating. We re-sort
    // here rather than rely on caller order to keep the donor invariant
    // local to this block.
    let last_addr = prefix[last_index].0;
    let last_consumed = selected[&last_addr];
    if last_consumed < min_input_amount && prefix.len() > 1 {
        let shift = min_input_amount - last_consumed;
        let donor_threshold = min_input_amount.saturating_add(shift);
        let mut donor_candidates: Vec<&(PlatformAddress, Credits)> = prefix
            .iter()
            .filter(|(addr, _)| *addr != last_addr)
            .collect();
        donor_candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.1));
        let donor_addr = donor_candidates
            .into_iter()
            .find(|(_, balance)| *balance >= donor_threshold)
            .map(|(addr, _)| *addr);
        let Some(donor_addr) = donor_addr else {
            return Err(PlatformWalletError::AddressOperation(format!(
                "Cannot satisfy per-input minimum: trimming the last input to \
                 {} (below {}) and no peer has ≥ {} of headroom to redistribute",
                last_consumed, min_input_amount, donor_threshold,
            )));
        };
        let donor_consumed = selected[&donor_addr];
        selected.insert(donor_addr, donor_consumed.saturating_sub(shift));
        selected.insert(last_addr, last_consumed.saturating_add(shift));
    }

    // TODO(platform#3040): replace with chain-time fee API. Static estimate
    // can be ~2.3x below chain-time, leaving small `output[0]` at risk.
    let estimated_fee = PlatformAddressWallet::estimate_fee_for_inputs(
        selected.len(),
        output_count,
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

    // TODO(platform#3040): drop the heuristic 3x safety band once chain-time
    // fee API lands; current ~2.3x observed gap is not a proven boundary.
    const REDUCE_OUTPUT_FEE_SAFETY_MULTIPLE: Credits = 3;
    let safe_threshold = estimated_fee.saturating_mul(REDUCE_OUTPUT_FEE_SAFETY_MULTIPLE);
    if output_0 < safe_threshold {
        tracing::warn!(
            output_0,
            estimated_fee,
            safety_multiple = REDUCE_OUTPUT_FEE_SAFETY_MULTIPLE,
            tracking_issue = "platform#3040",
            "[ReduceOutput(0)] output 0 ({} credits) is within {}x of the static estimated \
             fee ({} credits); chain-time fee may exceed the static estimate (platform#3040), \
             risking on-chain rejection. Consider raising output 0 or switching to \
             [DeductFromInput(0)].",
            output_0,
            REDUCE_OUTPUT_FEE_SAFETY_MULTIPLE,
            estimated_fee,
        );
    }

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

/// Augment `user_outputs` with an explicit change output absorbing the
/// surplus `Σ inputs − Σ user_outputs`. Caller MUST invoke
/// [`validate_change_address`] first to rule out collisions; this fn
/// re-checks the user_outputs side defensively, rejects the no-surplus
/// case, and rejects residuals below the protocol per-output minimum
/// (`OutputBelowMinimumError`, code 10810).
fn augment_outputs_with_change(
    mut user_outputs: BTreeMap<PlatformAddress, Credits>,
    change_addr: PlatformAddress,
    input_sum: Credits,
    platform_version: &PlatformVersion,
) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
    if user_outputs.contains_key(&change_addr) {
        return Err(PlatformWalletError::AddressOperation(format!(
            "output_change_address {change_addr:?} already appears in user_outputs; \
             refusing to silently merge a change-output amount into a caller-declared \
             output. Pick a fresh change_addr.",
        )));
    }
    let user_output_sum: Credits = saturating_sum_credits(user_outputs.values().copied());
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
mod auto_select_tests;
