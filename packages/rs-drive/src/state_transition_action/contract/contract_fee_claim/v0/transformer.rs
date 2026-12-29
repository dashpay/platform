use crate::drive::contract::fee_pots::types::ContractFeeShareHolding;
use crate::state_transition_action::contract::contract_fee_claim::v0::{
    ContractFeeClaimTransitionActionV0, ContractFeeShareClaimSettlement,
};
use dpp::block::epoch::EpochIndex;
use dpp::fee::Credits;
use dpp::identifier::Identifier;
use dpp::prelude::TimestampMillis;
use dpp::state_transition::contract_fee_claim_transition::v0::ContractFeeClaimTransitionV0;
use std::collections::BTreeMap;

impl ContractFeeClaimTransitionActionV0 {
    /// The action of a borrowed transition, carrying the epoch and the block time of the claim,
    /// what each recipient is paid and whose moderation action counts the claim resets
    pub fn from_borrowed_transition_with_payouts(
        value: &ContractFeeClaimTransitionV0,
        epoch_index: EpochIndex,
        time_ms: TimestampMillis,
        payouts: BTreeMap<Identifier, Credits>,
        settled_action_counts: Vec<Identifier>,
    ) -> Self {
        let ContractFeeClaimTransitionV0 {
            owner_id,
            data_contract_id,
            identity_contract_nonce,
            pot,
            user_fee_increase,
            ..
        } = value;
        ContractFeeClaimTransitionActionV0 {
            claimant_id: *owner_id,
            data_contract_id: *data_contract_id,
            identity_contract_nonce: *identity_contract_nonce,
            pot: *pot,
            epoch_index,
            time_ms,
            payouts,
            settled_action_counts,
            fee_share_settlement: None,
            user_fee_increase: *user_fee_increase,
        }
    }

    /// The action of a borrowed transition that claims the signer's holding of the contract's
    /// fee shares: the signer alone is paid `owed` out of the owner pot, and its holding
    /// becomes `holding_after_claim`, `None` when it is removed.
    pub fn from_borrowed_transition_with_fee_share_claim(
        value: &ContractFeeClaimTransitionV0,
        epoch_index: EpochIndex,
        time_ms: TimestampMillis,
        owed: Credits,
        holding_after_claim: Option<ContractFeeShareHolding>,
    ) -> Self {
        let mut action = Self::from_borrowed_transition_with_payouts(
            value,
            epoch_index,
            time_ms,
            BTreeMap::from([(value.owner_id, owed)]),
            vec![],
        );
        action.fee_share_settlement = Some(
            ContractFeeShareClaimSettlement::of_holding_after_claim(holding_after_claim),
        );
        action
    }
}
