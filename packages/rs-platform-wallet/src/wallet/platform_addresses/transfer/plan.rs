//! What a transfer spends and keeps for its fee, worked out before anything is signed.

use std::collections::BTreeMap;

use dpp::address_funds::{AddressFundsFeeStrategyStep, AddressWitness, PlatformAddress};
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::identity::KeyType;
use dpp::prelude::AddressNonce;
use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
use dpp::state_transition::StateTransitionStructureValidation;
use dpp::version::PlatformVersion;

use super::{
    names_a_p2pqkh_address, select_auto_inputs_within_limits, selected_transfer_size,
    transfer_size_with_full_witnesses, AutoSelectCandidates, InputSelection,
};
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
    /// without the address type, no account, no address to spend from, or balances that could
    /// not be read.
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
        if names_a_p2pqkh_address(&InputSelection::Auto, outputs) {
            self.require_p2pqkh_addresses_active(
                "the transfer names a P2PQKH address and was not planned",
            )
            .await?;
        }
        let (candidates, p2pqkh_key_types, platform_version) = self
            .auto_select_candidates(account_index, outputs, address_signer, None)
            .await?;
        // The transfer is refused before it is signed while a pending operation holds one of
        // its inputs, so the preflight offers no such plan, as the plan or as the most.
        let not_held = |plan: TransferPlan| {
            self.ensure_no_pending_spend(plan.inputs.keys())?;
            Ok(plan)
        };
        Ok(TransferPreflight {
            max_sendable: max_sendable(&candidates, outputs, platform_version, |raised| {
                plan_auto_transfer(
                    candidates.clone(),
                    raised,
                    fee_strategy,
                    &p2pqkh_key_types,
                    platform_version,
                )
                .and_then(not_held)
                .is_ok()
            }),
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

    /// The plan of a transfer whose inputs the wallet chooses.
    pub(super) async fn plan_transfer<S: Signer<PlatformAddress>>(
        &self,
        account_index: u32,
        outputs: &BTreeMap<PlatformAddress, Credits>,
        fee_strategy: &[AddressFundsFeeStrategyStep],
        address_signer: &S,
        explicit_version: Option<&PlatformVersion>,
    ) -> Result<TransferPlan, PlatformWalletError> {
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
    if let Some(refusal) = transition
        .validate_structure(platform_version)
        .errors
        .into_iter()
        .next()
    {
        return Err(PlatformWalletError::AddressOperation(format!(
            "the network would refuse the transfer: {refusal}"
        )));
    }
    // An address type the version does not have yet is refused by the node before the
    // structure is looked at.
    let active = transition.active_version_range();
    if !active.contains(&platform_version.protocol_version) {
        return Err(PlatformWalletError::AddressOperation(format!(
            "the network would refuse the transfer: it names an address type that exists from \
             protocol version {}, and the network runs {}",
            active.start(),
            platform_version.protocol_version
        )));
    }
    Ok(())
}

/// The largest amount found that output 0 can carry with the other outputs as given.
/// `accepts` says whether the transfer of the outputs it is handed can be planned: the
/// selection is asked, so that no amount is promised that the transfer would then refuse.
///
/// The amounts a transfer accepts are not one range. Each further input raises the fee, so an
/// amount one input pays for can be accepted where a larger one, which needs a second input
/// and its fee, is not. So the amounts are searched in stretches, one for each number of
/// inputs the version allows with the largest balances first, from the stretch that sends
/// most downwards.
///
/// Within a stretch an amount is refused for one of two reasons: too large, when the inputs
/// do not hold it with the fee, or too small, when the output is below the version's minimum
/// or, with the fee taken from it, below the fee. So the two ends are asked. The top is the
/// answer where the fee comes out of the output. Otherwise the bottom, the smallest amount
/// the stretch and the minimum allow, is the amount the inputs afford most easily: where it
/// is accepted, the largest accepted amount above it is narrowed down, with nothing below it
/// asked. Every answer was accepted by `accepts`; 0 when no stretch has one.
fn max_sendable(
    candidates: &AutoSelectCandidates,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    platform_version: &PlatformVersion,
    accepts: impl Fn(&BTreeMap<PlatformAddress, Credits>) -> bool,
) -> Credits {
    let Some((first, first_amount)) = outputs.iter().next() else {
        return 0;
    };
    let others = saturating_sum_credits(outputs.values().copied()).saturating_sub(*first_amount);
    let accepts = |amount: Credits| {
        let mut raised = outputs.clone();
        raised.insert(*first, amount);
        accepts(&raised)
    };
    let limits = &platform_version.dpp.state_transitions;
    let min_output = limits.address_funds.min_output_amount;
    let mut balances: Vec<Credits> = candidates.iter().map(|(_, balance)| *balance).collect();
    balances.sort_unstable_by(|a, b| b.cmp(a));
    // What the largest balances hold together, less the other outputs: no transfer from that
    // many inputs sends more through output 0.
    let mut ceilings: Vec<Credits> = balances
        .iter()
        .take(usize::from(limits.max_address_inputs))
        .scan(0, |held: &mut Credits, balance| {
            *held = held.saturating_add(*balance);
            Some(held.saturating_sub(others))
        })
        .collect();
    ceilings.dedup();
    for (stretch, ceiling) in ceilings.iter().copied().enumerate().rev() {
        if accepts(ceiling) {
            return ceiling;
        }
        let above = if stretch == 0 {
            0
        } else {
            ceilings[stretch - 1]
        };
        let bottom = above.saturating_add(1).max(min_output);
        if bottom >= ceiling || !accepts(bottom) {
            continue;
        }
        // The largest accepted amount in [bottom, ceiling).
        let (mut accepted, mut refused) = (bottom, ceiling);
        while refused - accepted > 1 {
            let amount = accepted + (refused - accepted) / 2;
            if accepts(amount) {
                accepted = amount;
            } else {
                refused = amount;
            }
        }
        return accepted;
    }
    0
}

#[cfg(test)]
mod plan_tests;
