use crate::balances::credits::MAX_CREDITS;
use crate::consensus::basic::contract_moderation::{
    InvalidFeeShareAmountError, InvalidFeeSharePriceError,
};
use crate::state_transition::batch_transition::share_base_transition::share_base_transition_accessors::ShareBaseTransitionAccessors;
use crate::state_transition::batch_transition::share_base_transition::v0::v0_methods::ShareBaseTransitionV0Methods;
use crate::state_transition::batch_transition::share_set_price_transition::v0::v0_methods::ShareSetPriceTransitionV0Methods;
use crate::state_transition::batch_transition::share_set_price_transition::ShareSetPriceTransition;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_value::Identifier;
use platform_version::version::PlatformVersion;

pub(super) trait ShareSetPriceTransitionStructureValidationV0 {
    fn validate_structure_v0(
        &self,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError>;
}

impl ShareSetPriceTransitionStructureValidationV0 for ShareSetPriceTransition {
    /// An offer names at least one share and no more than a contract can have
    /// (`SystemLimits::max_contract_fee_shares`), a price of at least 1 credit a share, and
    /// costs as a whole no more credits than there are (`MAX_CREDITS`), so that no purchase
    /// from it can ever ask for an amount that does not fit. The product is taken in 128 bits.
    /// A withdrawal has nothing to judge.
    fn validate_structure_v0(
        &self,
        _owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let Some(offer) = self.offer() else {
            return Ok(SimpleConsensusValidationResult::new());
        };
        let contract_id = self.base().data_contract_id();
        let max_shares = platform_version.system_limits.max_contract_fee_shares;
        if offer.shares == 0 || offer.shares > max_shares {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                InvalidFeeShareAmountError::new(contract_id, offer.shares, max_shares).into(),
            ));
        }

        if offer.price_per_share == 0 || offer.total_price().is_none() {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                InvalidFeeSharePriceError::new(
                    contract_id,
                    offer.shares,
                    offer.price_per_share,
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
    use crate::data_contract::config::fee_shares::ContractFeeShareOffer;
    use crate::state_transition::batch_transition::share_base_transition::v0::ShareBaseTransitionV0;
    use crate::state_transition::batch_transition::share_base_transition::ShareBaseTransition;
    use crate::state_transition::batch_transition::share_set_price_transition::validate_structure::ShareSetPriceTransitionStructureValidation;
    use crate::state_transition::batch_transition::share_set_price_transition::ShareSetPriceTransitionV0;
    use assert_matches::assert_matches;

    const OWNER: [u8; 32] = [1; 32];
    const CONTRACT: [u8; 32] = [3; 32];

    fn set_price(offer: Option<(u32, u64)>) -> ShareSetPriceTransition {
        ShareSetPriceTransition::V0(ShareSetPriceTransitionV0 {
            base: ShareBaseTransition::V0(ShareBaseTransitionV0 {
                identity_contract_nonce: 1,
                data_contract_id: Identifier::from(CONTRACT),
            }),
            offer: offer.map(|(shares, price_per_share)| ContractFeeShareOffer {
                shares,
                price_per_share,
            }),
        })
    }

    fn validate(transition: &ShareSetPriceTransition) -> SimpleConsensusValidationResult {
        transition
            .validate_structure(Identifier::from(OWNER), PlatformVersion::latest())
            .expect("expected the structure to be judged")
    }

    #[test]
    fn should_accept_the_smallest_and_the_largest_offer_and_a_withdrawal() {
        let max_shares = PlatformVersion::latest()
            .system_limits
            .max_contract_fee_shares;
        assert!(validate(&set_price(None)).is_valid());
        assert!(validate(&set_price(Some((1, 1)))).is_valid());
        assert!(validate(&set_price(Some((max_shares, 1)))).is_valid());
        // One share at the most credits there are.
        assert!(validate(&set_price(Some((1, MAX_CREDITS)))).is_valid());
        // Every share a contract can have, at the highest price the whole offer still fits.
        assert!(validate(&set_price(Some((
            max_shares,
            MAX_CREDITS / u64::from(max_shares)
        ))))
        .is_valid());
    }

    #[test]
    fn should_refuse_an_offer_of_no_shares_or_of_more_than_a_contract_can_have() {
        let max_shares = PlatformVersion::latest()
            .system_limits
            .max_contract_fee_shares;
        for shares in [0, max_shares + 1, u32::MAX] {
            let result = validate(&set_price(Some((shares, 5))));
            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(BasicError::InvalidFeeShareAmountError(error))]
                    if error.shares() == shares
                        && error.max_shares() == max_shares
                        && error.contract_id() == Identifier::from(CONTRACT)
            );
            assert_eq!(result.errors[0].code(), 10907);
        }
    }

    #[test]
    fn should_refuse_a_price_of_no_credits() {
        let result = validate(&set_price(Some((5, 0))));
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::BasicError(BasicError::InvalidFeeSharePriceError(error))]
                if error.shares() == 5
                    && error.price_per_share() == 0
                    && error.max_total_price() == MAX_CREDITS
                    && error.contract_id() == Identifier::from(CONTRACT)
        );
        assert_eq!(result.errors[0].code(), 10909);
    }

    #[test]
    fn should_refuse_an_offer_that_costs_more_credits_than_there_are() {
        let max_shares = PlatformVersion::latest()
            .system_limits
            .max_contract_fee_shares;
        for (shares, price_per_share) in [
            // One credit above the most there are.
            (1, MAX_CREDITS + 1),
            (2, MAX_CREDITS / 2 + 1),
            (max_shares, MAX_CREDITS / u64::from(max_shares) + 1),
            // A product that does not fit in 64 bits.
            (max_shares, u64::MAX),
            (3, u64::MAX / 3 + 1),
        ] {
            let result = validate(&set_price(Some((shares, price_per_share))));
            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(BasicError::InvalidFeeSharePriceError(error))]
                    if error.shares() == shares && error.price_per_share() == price_per_share,
                "{shares} shares at {price_per_share}"
            );
        }
    }

    #[test]
    fn should_refuse_a_set_price_as_not_active_where_fee_shares_are_not_selected() {
        // Every protocol version before 16, where fee shares start
        for protocol_version in 1..16 {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("expected the protocol version");
            for transition in [set_price(Some((1, 1))), set_price(None)] {
                let result = transition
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
}
