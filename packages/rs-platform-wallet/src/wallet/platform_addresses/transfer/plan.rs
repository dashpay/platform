//! What a transfer spends and keeps for its fee, worked out before anything is signed.

use std::collections::BTreeMap;

use dpp::address_funds::{AddressFundsFeeStrategyStep, AddressWitness, PlatformAddress};
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::identity::KeyType;
use dpp::prelude::AddressNonce;
use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
use dpp::state_transition::StateTransitionStructureValidation;
use dpp::version::{PlatformVersion, ProtocolVersion};

use super::{
    each_input_set_by_witness_kind, names_a_post_quantum_address, select_auto_inputs_within_limits,
    selected_transfer_size, transfer_size_with_full_witnesses, AutoSelectCandidates,
    InputSelection,
};
use crate::wallet::asset_lock::orchestration::refuse_unless_valid;
use crate::wallet::platform_addresses::admission_reserve::transfer_admission_reserve;
use crate::wallet::platform_addresses::archive_reserve::{archive_fee_of_size, ArchiveReserve};
use crate::wallet::platform_addresses::saturating_sum_credits;
use crate::wallet::PlatformAddressWallet;
use crate::PlatformWalletError;

/// The inputs [`PlatformAddressWallet::transfer`] chooses with [`InputSelection::Auto`], and what
/// it keeps for the fee.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferPlan {
    /// Each chosen input address, and the credits taken from it. They add up to the outputs.
    pub inputs: BTreeMap<PlatformAddress, Credits>,
    /// The most the transfer can be charged, the archive fee included. Under
    /// `[DeductFromInput(0)]` input 0 keeps this much beside the credits taken from it; under
    /// `[ReduceOutput(0)]` output 0 holds at least this much, and receives what the fee leaves
    /// of it. The network admits the transfer on this figure and charges no more than it.
    pub fee_reserve: Credits,
}

/// What [`PlatformAddressWallet::preflight_transfer`] found.
#[derive(Debug)]
pub struct TransferPreflight {
    /// The plan of the transfer of the outputs as given, or why it cannot be made.
    pub plan: Result<TransferPlan, PlatformWalletError>,
    /// The largest amount found that output 0 (the lowest address) can carry, with the other
    /// outputs as given: with one output, the most that can be sent to it. Under
    /// `[DeductFromInput(0)]` the recipient receives all of it; under `[ReduceOutput(0)]` the fee
    /// comes out of it. 0 when the account can fund no transfer to these outputs.
    pub max_sendable: Credits,
}

impl PlatformAddressWallet {
    /// What [`Self::transfer`] with [`InputSelection::Auto`], these `outputs`, `fee_strategy`
    /// and `address_signer` would spend and keep for its fee, and the most it could send,
    /// without signing or sending anything. The balances are read from Platform, as the transfer
    /// reads them.
    ///
    /// A transfer the account cannot fund is not an error here: it is the `plan` of the answer,
    /// beside the most that could be sent.
    ///
    /// # Errors
    /// Those that keep the transfer from being planned at all:
    /// [`PlatformWalletError::InvalidParameter`] for no outputs or a fee strategy
    /// [`InputSelection::Auto`] does not take, and otherwise a `P2pqkh` output on a network
    /// without the address type, no account, no address to spend from, balances that could
    /// not be read, or a pending-operation store that could not be read while the most was
    /// worked out.
    pub async fn preflight_transfer<S: Signer<PlatformAddress>>(
        &self,
        account_index: u32,
        outputs: &BTreeMap<PlatformAddress, Credits>,
        fee_strategy: &[AddressFundsFeeStrategyStep],
        address_signer: &S,
    ) -> Result<TransferPreflight, PlatformWalletError> {
        // A caller's mistake, where the other refusals are the account's state.
        if outputs.is_empty() {
            return Err(PlatformWalletError::InvalidParameter(
                "Transfer requires at least one output address".to_string(),
            ));
        }
        if !auto_selection_takes(fee_strategy) {
            return Err(PlatformWalletError::InvalidParameter(
                AUTO_FEE_STRATEGIES.to_string(),
            ));
        }
        if names_a_post_quantum_address(&InputSelection::Auto, outputs) {
            self.require_p2pqkh_addresses_active(
                "the transfer names a post-quantum address and was not planned",
                "broadcast_state_transition",
                "a transfer that names a post-quantum Platform address",
            )
            .await?;
        }
        let (candidates, p2pqkh_key_types, platform_version) = self
            .auto_select_candidates(account_index, outputs, address_signer, None)
            .await?;
        // The transfer is refused before it is signed while a pending operation holds an address
        // of the account. The preflight offers no plan that takes from one that is held, as the
        // plan or as the most. One held beside the plan's is left to the transfer: it looks at
        // the earlier operation first, and goes through when that one is settled by then.
        let not_held = |plan: TransferPlan| {
            self.ensure_no_pending_spend(plan.inputs.keys())?;
            Ok(plan)
        };
        // A pending-operation store that could not be read says nothing of what can be sent:
        // it is the preflight's error, where any other refusal is an amount that cannot be.
        let not_planned = |refusal: PlatformWalletError| match refusal {
            PlatformWalletError::PendingOperationStore(_) => Err(refusal),
            _ => Ok(false),
        };
        Ok(TransferPreflight {
            max_sendable: max_sendable(
                &candidates,
                outputs,
                fee_strategy,
                &p2pqkh_key_types,
                platform_version,
                |raised| {
                    plan_auto_transfer(
                        candidates.clone(),
                        raised,
                        fee_strategy,
                        &p2pqkh_key_types,
                        platform_version,
                    )
                    .and_then(not_held)
                    .map(|_| true)
                    .or_else(not_planned)
                },
            )?,
            plan: plan_auto_transfer(
                candidates.clone(),
                outputs,
                fee_strategy,
                &p2pqkh_key_types,
                platform_version,
            )
            .and_then(not_held),
        })
    }

    /// The plan of a transfer whose inputs the wallet chooses, and the protocol version its
    /// fee was worked out at.
    pub(super) async fn plan_transfer<S: Signer<PlatformAddress>>(
        &self,
        account_index: u32,
        outputs: &BTreeMap<PlatformAddress, Credits>,
        fee_strategy: &[AddressFundsFeeStrategyStep],
        address_signer: &S,
        explicit_version: Option<&PlatformVersion>,
    ) -> Result<(TransferPlan, ProtocolVersion), PlatformWalletError> {
        let (candidates, p2pqkh_key_types, platform_version) = self
            .auto_select_candidates(account_index, outputs, address_signer, explicit_version)
            .await?;
        plan_auto_transfer(
            candidates,
            outputs,
            fee_strategy,
            &p2pqkh_key_types,
            platform_version,
        )
        .map(|plan| (plan, platform_version.protocol_version))
    }

    /// What a transfer from inputs the caller named keeps for its fee, for a caller that gave a
    /// limit. A `P2pqkh` input is counted with its public key in the witness, as the wallet's own
    /// signer writes it.
    pub(super) fn fee_reserve_of_named_inputs(
        &self,
        inputs: &BTreeMap<PlatformAddress, Credits>,
        outputs: &BTreeMap<PlatformAddress, Credits>,
        fee_strategy: &[AddressFundsFeeStrategyStep],
        platform_version: &PlatformVersion,
    ) -> Result<Credits, PlatformWalletError> {
        let p2pqkh_key_types: BTreeMap<PlatformAddress, KeyType> = self
            .p2pqkh_book()
            .records()
            .map(|record| (record.address(), record.slot.branch.key_type))
            .collect();
        let size = transfer_size_with_full_witnesses(
            inputs,
            outputs,
            fee_strategy,
            &p2pqkh_key_types,
            platform_version,
        )?
        .ok_or_else(|| {
            PlatformWalletError::InvalidParameter(
                "a fee limit cannot be held for an input whose witness the wallet does not \
                 know the size of: name inputs the wallet holds, or give no limit"
                    .to_string(),
            )
        })?;
        Ok(
            transfer_admission_reserve(inputs.keys(), outputs.keys(), platform_version)
                .saturating_add(archive_fee_of_size(size as u64, platform_version)),
        )
    }
}

const AUTO_FEE_STRATEGIES: &str = "InputSelection::Auto supports fee_strategy = \
     [DeductFromInput(0)] or [ReduceOutput(0)]; for other strategies use \
     InputSelection::Explicit";

/// Whether [`InputSelection::Auto`] takes `fee_strategy`.
fn auto_selection_takes(fee_strategy: &[AddressFundsFeeStrategyStep]) -> bool {
    matches!(
        fee_strategy,
        [AddressFundsFeeStrategyStep::DeductFromInput(0)]
            | [AddressFundsFeeStrategyStep::ReduceOutput(0)]
    )
}

/// The fee strategies [`InputSelection::Auto`] takes.
pub(super) fn require_auto_fee_strategy(
    fee_strategy: &[AddressFundsFeeStrategyStep],
) -> Result<(), PlatformWalletError> {
    if auto_selection_takes(fee_strategy) {
        return Ok(());
    }
    Err(PlatformWalletError::AddressOperation(
        AUTO_FEE_STRATEGIES.to_string(),
    ))
}

/// Refuses a transfer or withdrawal that would keep `fee` for its fee where the caller agreed to
/// `limit` at most. Nothing was signed.
pub(crate) fn refuse_fee_above_limit(
    fee: Credits,
    limit: Option<Credits>,
) -> Result<(), PlatformWalletError> {
    match limit {
        Some(max_fee_credits) if fee > max_fee_credits => {
            Err(PlatformWalletError::AddressFeeAboveLimit {
                fee_credits: fee,
                max_fee_credits,
            })
        }
        _ => Ok(()),
    }
}

/// The inputs chosen among `candidates` (address and balance) for `outputs`, and what the row
/// that pays the fee keeps for it: the figure the selection itself was held to.
pub(super) fn plan_auto_transfer(
    candidates: AutoSelectCandidates,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    fee_strategy: &[AddressFundsFeeStrategyStep],
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    platform_version: &PlatformVersion,
) -> Result<TransferPlan, PlatformWalletError> {
    let archive_reserve = ArchiveReserve::new(
        &candidates,
        |selected| {
            selected_transfer_size(
                selected,
                outputs,
                fee_strategy,
                p2pqkh_key_types,
                platform_version,
            )
        },
        platform_version,
    )?;
    let inputs = select_auto_inputs_within_limits(
        candidates.clone(),
        outputs,
        saturating_sum_credits(outputs.values().copied()),
        fee_strategy,
        p2pqkh_key_types,
        platform_version,
    )?;
    let chosen: AutoSelectCandidates = candidates
        .into_iter()
        .filter(|(address, _)| inputs.contains_key(address))
        .collect();
    require_valid_structure(
        &inputs,
        outputs,
        fee_strategy,
        p2pqkh_key_types,
        platform_version,
    )?;
    let fee_reserve = transfer_admission_reserve(inputs.keys(), outputs.keys(), platform_version)
        .saturating_add(archive_reserve.for_inputs(&chosen));
    Ok(TransferPlan {
        inputs,
        fee_reserve,
    })
}

/// Refuses a planned transfer the network's structure rules refuse: an output of a type the
/// protocol version does not pay, one below the minimum, too many of them. The rules are the
/// transition's own, asked of the transfer as it would be built, so a plan is not offered that
/// the transfer then fails on. A transfer whose witnesses the wallet cannot shape is left to
/// the check made when it is built.
///
/// # Errors
/// Nothing was signed yet, so both refusals are `NotSent`:
/// - the consensus error of the rule, as a node would answer it
///   ([`PlatformWalletError::consensus_error`]);
/// - the SDK's `ProtocolVersionNotActive` for an address type `platform_version` does not have.
fn require_valid_structure(
    inputs: &BTreeMap<PlatformAddress, Credits>,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    fee_strategy: &[AddressFundsFeeStrategyStep],
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    platform_version: &PlatformVersion,
) -> Result<(), PlatformWalletError> {
    let Some(input_witnesses) = inputs
        .keys()
        .map(|address| {
            AddressWitness::unsigned_placeholder(address, p2pqkh_key_types.get(address).copied())
        })
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(());
    };
    let transition = AddressFundsTransferTransition::from_inputs_with_witnesses(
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
    .map_err(|e| {
        PlatformWalletError::AddressOperation(format!("the transfer cannot be built: {e}"))
    })?;
    refuse_unless_valid(transition.validate_structure(platform_version))
        .map_err(PlatformWalletError::before_dispatch)?;
    // An address type the version does not have yet is refused by the node before the
    // structure is looked at.
    let active = transition.active_version_range();
    if !active.contains(&platform_version.protocol_version) {
        return Err(dash_sdk::Error::ProtocolVersionNotActive {
            method: "broadcast_state_transition",
            required: *active.start(),
            feature: Some("a transfer that names this type of Platform address"),
            network: platform_version.protocol_version,
            // The SDK's own version was held to the address types before planning
            // (`require_p2pqkh_addresses_active`), so an earlier one here is the version the
            // caller fixed for the transfer: no answer of the network lifts the refusal.
            pinned: true,
            cause: None,
        }
        .into());
    }
    Ok(())
}

/// The largest amount found that output 0 can carry with the other outputs as given.
/// `accepts` says whether the transfer of the outputs it is handed can be planned: the
/// selection is asked, so that no amount is promised that the transfer would then refuse.
///
/// The amounts a transfer accepts are not one range: each further input raises the fee, and
/// inputs of one witness kind can pay for what larger ones of another kind cannot. So the
/// amounts are not searched. The most is worked out for each set of inputs the selection can
/// take, with the fee the selection itself keeps for that set: what the set holds, less the
/// other outputs and, where an input pays the fee, less the fee. The sets are then asked from
/// the one that sends most downwards, and the first accepted is the answer.
///
/// The fee of a set depends a little on the amount, which takes fewer bytes when it is
/// smaller. It is taken at the largest amount first, and the answer is then raised as far as
/// the fee at the smallest amount allows.
///
/// A set whose most is below the version's smallest output is not asked, so an account that
/// can fund nothing costs no planning. The amount of output 0 as given is the answer where it
/// can be planned and nothing larger was found. 0 when nothing can be sent.
///
/// # Errors
/// The error of `accepts`, when it could not say whether an amount can be planned.
fn max_sendable(
    candidates: &AutoSelectCandidates,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    fee_strategy: &[AddressFundsFeeStrategyStep],
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    platform_version: &PlatformVersion,
    accepts: impl Fn(&BTreeMap<PlatformAddress, Credits>) -> Result<bool, PlatformWalletError>,
) -> Result<Credits, PlatformWalletError> {
    let Some((first, first_amount)) = outputs.iter().next() else {
        return Ok(0);
    };
    let accepts = |amount: Credits| {
        let mut raised = outputs.clone();
        raised.insert(*first, amount);
        accepts(&raised)
    };
    let mut found = 0;
    for (least, at_most) in most_of_each_input_set(
        candidates,
        outputs,
        fee_strategy,
        p2pqkh_key_types,
        platform_version,
    )
    .unwrap_or_default()
    {
        if !accepts(least)? {
            continue;
        }
        // The largest accepted amount in [least, at_most].
        let mut accepted = least;
        let mut refused = at_most.saturating_add(1);
        while refused - accepted > 1 {
            let amount = accepted + (refused - accepted) / 2;
            if accepts(amount)? {
                accepted = amount;
            } else {
                refused = amount;
            }
        }
        found = accepted;
        break;
    }
    if found < *first_amount && accepts(*first_amount)? {
        return Ok(*first_amount);
    }
    Ok(found)
}

/// What each set of inputs the selection can take sends through output 0 at most, largest
/// first: the amount with the fee of the largest amount, and the amount with the fee of the
/// smallest. The sets are the largest balances together, as the selection takes them first,
/// and those it turns to when they do not fit.
fn most_of_each_input_set(
    candidates: &AutoSelectCandidates,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    fee_strategy: &[AddressFundsFeeStrategyStep],
    p2pqkh_key_types: &BTreeMap<PlatformAddress, KeyType>,
    platform_version: &PlatformVersion,
) -> Result<Vec<(Credits, Credits)>, PlatformWalletError> {
    let Some(first) = outputs.keys().next() else {
        return Ok(Vec::new());
    };
    let limits = &platform_version.dpp.state_transitions;
    let min_output = limits.address_funds.min_output_amount.max(1);
    let others = saturating_sum_credits(outputs.values().skip(1).copied());
    let first_input_pays_the_fee = matches!(
        fee_strategy,
        [AddressFundsFeeStrategyStep::DeductFromInput(0)]
    );
    let archive_reserve_with = |amount: Credits| {
        let mut sized = outputs.clone();
        sized.insert(*first, amount);
        ArchiveReserve::new(
            candidates,
            move |selected| {
                selected_transfer_size(
                    selected,
                    &sized,
                    fee_strategy,
                    p2pqkh_key_types,
                    platform_version,
                )
            },
            platform_version,
        )
    };
    let (largest_amount, smallest_amount) = (
        archive_reserve_with(Credits::MAX)?,
        archive_reserve_with(min_output)?,
    );
    let mut most: Vec<(Credits, Credits)> = Vec::new();
    let mut add = |inputs: AutoSelectCandidates| {
        let held = saturating_sum_credits(inputs.iter().map(|(_, balance)| *balance))
            .saturating_sub(others);
        let less_the_fee = |archive_reserve: &ArchiveReserve| {
            if !first_input_pays_the_fee {
                return held;
            }
            held.saturating_sub(
                transfer_admission_reserve(
                    inputs.iter().map(|(address, _)| address),
                    outputs.keys(),
                    platform_version,
                )
                .saturating_add(archive_reserve.for_inputs(&inputs)),
            )
        };
        let at_most = less_the_fee(&smallest_amount);
        if at_most >= min_output {
            most.push((less_the_fee(&largest_amount).max(min_output), at_most));
        }
        Ok(())
    };
    let mut largest_together = candidates.clone();
    largest_together.sort_by_key(|candidate| std::cmp::Reverse(candidate.1));
    for count in 1..=largest_together
        .len()
        .min(usize::from(limits.max_address_inputs))
    {
        add(largest_together[..count].to_vec())?;
    }
    each_input_set_by_witness_kind(
        candidates,
        first_input_pays_the_fee,
        p2pqkh_key_types,
        platform_version,
        &mut add,
    )?;
    most.sort_unstable_by(|a, b| b.cmp(a));
    most.dedup();
    Ok(most)
}

#[cfg(test)]
mod plan_tests;
