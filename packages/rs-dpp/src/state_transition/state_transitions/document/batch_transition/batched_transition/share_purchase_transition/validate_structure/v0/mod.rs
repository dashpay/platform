use crate::balances::credits::MAX_CREDITS;
use crate::consensus::basic::contract_moderation::{
    FeeSharePurchaseFromOurselfError, InvalidFeeShareAgreedPriceError, InvalidFeeShareAmountError,
};
use crate::state_transition::batch_transition::share_base_transition::share_base_transition_accessors::ShareBaseTransitionAccessors;
use crate::state_transition::batch_transition::share_base_transition::v0::v0_methods::ShareBaseTransitionV0Methods;
use crate::state_transition::batch_transition::share_purchase_transition::v0::v0_methods::SharePurchaseTransitionV0Methods;
use crate::state_transition::batch_transition::share_purchase_transition::SharePurchaseTransition;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_value::Identifier;
use platform_version::version::PlatformVersion;

pub(super) trait SharePurchaseTransitionStructureValidationV0 {
    fn validate_structure_v0(
        &self,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError>;
}

impl SharePurchaseTransitionStructureValidationV0 for SharePurchaseTransition {
    /// A purchase names at least one share and no more than a contract can have
    /// (`SystemLimits::max_contract_fee_shares`), never buys from the identity that signs it,
    /// which would settle and write one holding twice and move credits to where they came
    /// from, and agrees to a price that some offer could ask for: at least 1 credit a share,
    /// the lowest price an offer may have, and no more credits than there are (`MAX_CREDITS`).
    fn validate_structure_v0(
        &self,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let contract_id = self.base().data_contract_id();
        let max_shares = platform_version.system_limits.max_contract_fee_shares;
        if self.shares() == 0 || self.shares() > max_shares {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                InvalidFeeShareAmountError::new(contract_id, self.shares(), max_shares).into(),
            ));
        }

        if self.seller_id() == owner_id {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                FeeSharePurchaseFromOurselfError::new(contract_id, owner_id).into(),
            ));
        }

        if self.total_agreed_price() < u64::from(self.shares())
            || self.total_agreed_price() > MAX_CREDITS
        {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                InvalidFeeShareAgreedPriceError::new(
                    contract_id,
                    self.shares(),
                    self.total_agreed_price(),
                    MAX_CREDITS,
                )
                .into(),
            ));
        }

        Ok(SimpleConsensusValidationResult::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consensus::basic::BasicError;
    use crate::consensus::codes::ErrorWithCode;
    use crate::consensus::ConsensusError;
    use crate::state_transition::batch_transition::share_base_transition::v0::ShareBaseTransitionV0;
    use crate::state_transition::batch_transition::share_base_transition::ShareBaseTransition;
    use crate::state_transition::batch_transition::share_purchase_transition::validate_structure::SharePurchaseTransitionStructureValidation;
    use crate::state_transition::batch_transition::share_purchase_transition::SharePurchaseTransitionV0;
    use assert_matches::assert_matches;

    const OWNER: [u8; 32] = [1; 32];
    const SELLER: [u8; 32] = [2; 32];
    const CONTRACT: [u8; 32] = [3; 32];

    fn purchase(seller: [u8; 32], shares: u32, total_agreed_price: u64) -> SharePurchaseTransition {
        SharePurchaseTransition::V0(SharePurchaseTransitionV0 {
            base: ShareBaseTransition::V0(ShareBaseTransitionV0 {
                identity_contract_nonce: 1,
                data_contract_id: Identifier::from(CONTRACT),
            }),
            seller_id: Identifier::from(seller),
            shares,
            total_agreed_price,
        })
    }

    fn validate(transition: &SharePurchaseTransition) -> SimpleConsensusValidationResult {
        transition
            .validate_structure(Identifier::from(OWNER), PlatformVersion::latest())
            .expect("expected the structure to be judged")
    }

    #[test]
    fn should_accept_the_smallest_and_the_largest_purchase() {
        let max_shares = PlatformVersion::latest()
            .system_limits
            .max_contract_fee_shares;
        assert!(validate(&purchase(SELLER, 1, 1)).is_valid());
        assert!(validate(&purchase(SELLER, 1, MAX_CREDITS)).is_valid());
        assert!(validate(&purchase(SELLER, max_shares, u64::from(max_shares))).is_valid());
        assert!(validate(&purchase(SELLER, max_shares, MAX_CREDITS)).is_valid());
    }

    #[test]
    fn should_refuse_a_purchase_of_no_shares_or_of_more_than_a_contract_can_have() {
        let max_shares = PlatformVersion::latest()
            .system_limits
            .max_contract_fee_shares;
        for shares in [0, max_shares + 1, u32::MAX] {
            let result = validate(&purchase(SELLER, shares, MAX_CREDITS));
            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(BasicError::InvalidFeeShareAmountError(error))]
                    if error.shares() == shares && error.max_shares() == max_shares
            );
            assert_eq!(result.errors[0].code(), 10907);
        }
    }

    #[test]
    fn should_refuse_a_purchase_from_the_signer() {
        let result = validate(&purchase(OWNER, 5, 5));
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::BasicError(BasicError::FeeSharePurchaseFromOurselfError(error))]
                if error.identity_id() == Identifier::from(OWNER)
                    && error.contract_id() == Identifier::from(CONTRACT)
        );
        assert_eq!(result.errors[0].code(), 10911);
    }

    #[test]
    fn should_refuse_an_agreed_price_no_offer_could_ask_for() {
        for (shares, total_agreed_price) in [
            // Nothing at all, and one credit short of 1 credit a share.
            (1, 0),
            (5, 4),
            (1_000_000, 999_999),
            // More credits than there are.
            (1, MAX_CREDITS + 1),
            (5, u64::MAX),
        ] {
            let result = validate(&purchase(SELLER, shares, total_agreed_price));
            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(BasicError::InvalidFeeShareAgreedPriceError(error))]
                    if error.shares() == shares
                        && error.total_agreed_price() == total_agreed_price
                        && error.max_total_price() == MAX_CREDITS
                        && error.contract_id() == Identifier::from(CONTRACT),
                "{shares} shares for {total_agreed_price}"
            );
            assert_eq!(result.errors[0].code(), 10910);
        }
    }

    #[test]
    fn should_refuse_a_purchase_as_not_active_where_fee_shares_are_not_selected() {
        // Every protocol version before 16, where fee shares start
        for protocol_version in 1..16 {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("expected the protocol version");
            let result = purchase(SELLER, 1, 1)
                .validate_structure(Identifier::from(OWNER), platform_version)
                .expect("expected the structure to be judged");
            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(error))]
                    if error.state_transition_type() == "ContractFeeShares"
            );
            assert_eq!(result.errors[0].code(), 10603);
        }
    }
}
