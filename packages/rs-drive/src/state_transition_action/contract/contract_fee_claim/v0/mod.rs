mod transformer;

use crate::drive::contract::fee_pots::types::ContractFeeShareHolding;
use dpp::block::epoch::EpochIndex;
use dpp::data_contract::document_type::action_fees::ContractFeePot;
use dpp::fee::Credits;
use dpp::identifier::Identifier;
use dpp::prelude::{IdentityNonce, TimestampMillis, UserFeeIncrease};
use std::collections::BTreeMap;

/// What the claim of a holding of a contract's fee shares leaves of the holding, as settled
/// when the transition was validated. Only the claim of the owner pot of a contract that
/// declares fee shares carries one: every other claim carries none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContractFeeShareClaimSettlement {
    /// The claimant's holding is written as the claim leaves it: settled at the index the
    /// claim was paid at, with nothing unclaimed.
    Updated(ContractFeeShareHolding),
    /// The claimant's holding had no shares left, so the claim removes it.
    Removed,
}

impl ContractFeeShareClaimSettlement {
    /// The settlement of a claim that leaves `holding_after_claim`, as the accounting gives
    /// it: `None` for a holding left with no shares.
    pub fn of_holding_after_claim(holding_after_claim: Option<ContractFeeShareHolding>) -> Self {
        match holding_after_claim {
            Some(holding) => ContractFeeShareClaimSettlement::Updated(holding),
            None => ContractFeeShareClaimSettlement::Removed,
        }
    }

    /// The claimant's holding after the claim, `None` when the claim removes it.
    pub fn holding_after_claim(&self) -> Option<ContractFeeShareHolding> {
        match self {
            ContractFeeShareClaimSettlement::Updated(holding) => Some(*holding),
            ContractFeeShareClaimSettlement::Removed => None,
        }
    }
}

/// action v0
#[derive(Debug, Clone)]
pub struct ContractFeeClaimTransitionActionV0 {
    /// the claimant that signed
    pub claimant_id: Identifier,
    /// the contract whose pot is paid out
    pub data_contract_id: Identifier,
    /// the claimant's nonce for the contract, used to prevent replay attacks
    pub identity_contract_nonce: IdentityNonce,
    /// the pot that is paid out
    pub pot: ContractFeePot,
    /// the epoch of the claim, recorded with the pot's last claim
    pub epoch_index: EpochIndex,
    /// the time of the block the claim executes in, recorded with the pot's last claim
    pub time_ms: TimestampMillis,
    /// what each recipient is paid, as settled when the transition was validated: the whole
    /// owner pot to the contract owner, an equal share of the moderators pot to every member
    /// of a declared moderation team, or a seated team's pot split by its proposal's reward
    /// split, or, on a contract that declares fee shares, what the claimant's holding is owed
    /// out of the owner pot, to the claimant alone. Never empty, and every amount is above
    /// zero.
    pub payouts: BTreeMap<Identifier, Credits>,
    /// the members of an elected contract's seated team whose moderation action counts the
    /// claim of its moderators pot split the pot by and resets; empty for every other claim
    pub settled_action_counts: Vec<Identifier>,
    /// what the claim leaves of the claimant's holding, written or removed, when the claim is
    /// of a holding of the contract's fee shares; `None` for every other claim. Such a claim
    /// records no last claim of the pot: the once-per-epoch rule does not apply to it.
    pub fee_share_settlement: Option<ContractFeeShareClaimSettlement>,
    /// fee multiplier
    pub user_fee_increase: UserFeeIncrease,
}
