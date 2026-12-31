use crate::address_funds::PlatformAddress;
use crate::consensus::state::address_funds::AddressesNotEnoughFundsError;
use crate::consensus::state::identity::IdentityInsufficientBalanceError;
use crate::fee::min_fee_with_user_fee_increase::min_fee_with_user_fee_increase;
use crate::fee::Credits;
use crate::prelude::AddressNonce;
use crate::state_transition::StateTransitionHasUserFeeIncrease;
use crate::validation::{ConsensusValidationResult, SimpleConsensusValidationResult};
use crate::ProtocolError;
use platform_value::Identifier;
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;

/// Trait for estimating fees for state transitions.
///
/// This trait provides a method to calculate estimated fees based on the
/// transition's characteristics (inputs, outputs, etc.).
pub trait StateTransitionEstimatedFeeValidation {
    /// Calculates the estimated minimum fee required for this state transition.
    ///
    /// The fee is calculated based on the number of inputs, outputs, and any
    /// transition-specific costs (e.g., key creation costs for identity creation).
    ///
    /// # Arguments
    ///
    /// * `platform_version` - The platform version containing fee configuration.
    ///
    /// # Returns
    ///
    /// The estimated fee in credits.
    fn calculate_min_required_fee(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, ProtocolError>;

    /// What the payer has to hold for the fee of this state transition before it is executed:
    /// its minimum fee, raised from protocol version 16 by the `user_fee_increase` it carries
    /// ([`min_fee_with_user_fee_increase`]). The balance pre-checks ask for this, and so does a
    /// client that sets funds aside for a transition with a fee increase.
    ///
    /// A fixed charge inside the minimum that settlement does not raise, the registration cost of
    /// a data contract, is not raised here either.
    ///
    /// The credits the transition moves, such as the amount of a transfer, come on top. So does
    /// what only a batch adds: its pre-check also asks for the compute fee of the shielded
    /// bundles it carries, for one.
    ///
    /// # Arguments
    ///
    /// * `platform_version` - The platform version containing fee configuration.
    ///
    /// # Returns
    ///
    /// The credits required for the fee.
    fn calculate_min_required_fee_with_user_fee_increase(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, ProtocolError>
    where
        Self: StateTransitionHasUserFeeIncrease,
    {
        min_fee_with_user_fee_increase(
            self.calculate_min_required_fee(platform_version)?,
            self.user_fee_increase(),
            platform_version,
        )
    }
}

/// Refuses an identity whose `balance` is below `required`.
pub(crate) fn validate_identity_balance_covers(
    identity_id: Identifier,
    balance: Credits,
    required: Credits,
) -> SimpleConsensusValidationResult {
    if balance < required {
        SimpleConsensusValidationResult::new_with_error(
            IdentityInsufficientBalanceError::new(identity_id, balance, required).into(),
        )
    } else {
        SimpleConsensusValidationResult::new()
    }
}

/// Trait for validating that address-based state transitions have sufficient funds for fees.
///
/// This trait extends fee estimation with validation capabilities specific to
/// address-based state transitions that pay fees from address balances rather
/// than identity balances.
pub trait StateTransitionAddressEstimatedFeeValidation:
    StateTransitionEstimatedFeeValidation + StateTransitionHasUserFeeIncrease
{
    /// Validates that sufficient funds are available to cover the estimated fee.
    ///
    /// This is a pre-check validation to quickly verify that the addresses
    /// referenced in the fee strategy have enough remaining balance to pay
    /// the estimated fee.
    ///
    /// # Arguments
    ///
    /// * `remaining_balances` - The remaining balances of addresses after input amounts are consumed.
    /// * `platform_version` - The platform version containing fee configuration.
    ///
    /// # Returns
    ///
    /// A validation result. If validation fails, contains an `AddressesNotEnoughFundsError`.
    fn validate_estimated_fee(
        &self,
        remaining_balances: &BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<Credits>, ProtocolError> {
        match platform_version
            .dpp
            .state_transitions
            .min_fee_with_user_fee_increase
        {
            0 => self.validate_estimated_fee_v0(remaining_balances, platform_version),
            1 => self.validate_estimated_fee_v1(remaining_balances, platform_version),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "validate_estimated_fee".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

    /// Version 0 of [`Self::validate_estimated_fee`]: the minimum fee, whatever the
    /// `user_fee_increase`.
    fn validate_estimated_fee_v0(
        &self,
        remaining_balances: &BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<Credits>, ProtocolError> {
        let required_fee = self.calculate_min_required_fee(platform_version)?;
        let amount_available = self.calculate_amount_available(remaining_balances);

        Ok(if amount_available < required_fee {
            ConsensusValidationResult::new_with_error(
                AddressesNotEnoughFundsError::new(remaining_balances.clone(), required_fee).into(),
            )
        } else {
            ConsensusValidationResult::new()
        })
    }

    /// Version 1 of [`Self::validate_estimated_fee`], from protocol version 16: the minimum fee
    /// raised by the `user_fee_increase` of the transition.
    fn validate_estimated_fee_v1(
        &self,
        remaining_balances: &BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<Credits>, ProtocolError> {
        let required_fee =
            self.calculate_min_required_fee_with_user_fee_increase(platform_version)?;
        let amount_available = self.calculate_amount_available(remaining_balances);

        Ok(if amount_available < required_fee {
            ConsensusValidationResult::new_with_error(
                AddressesNotEnoughFundsError::new(remaining_balances.clone(), required_fee).into(),
            )
        } else {
            ConsensusValidationResult::new()
        })
    }

    /// Calculates the total amount available for fee payment based on the fee strategy.
    ///
    /// This examines the transition's fee strategy and sums up the available credits
    /// from inputs (via `DeductFromInput`) and outputs (via `ReduceOutput`) that are
    /// designated for fee payment.
    ///
    /// # Arguments
    ///
    /// * `remaining_balances` - The remaining balances of addresses after input amounts are consumed.
    ///
    /// # Returns
    ///
    /// The total credits available for fee payment.
    fn calculate_amount_available(
        &self,
        remaining_balances: &BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
    ) -> Credits;
}

/// Trait for validating that identity-based state transitions have sufficient funds for fees.
///
/// This trait extends fee estimation with validation capabilities specific to
/// identity-based state transitions that pay fees from identity balances.
pub trait StateTransitionIdentityEstimatedFeeValidation:
    StateTransitionEstimatedFeeValidation + StateTransitionHasUserFeeIncrease
{
    /// Validates that sufficient identity balance is available to cover the estimated fee.
    ///
    /// # Arguments
    ///
    /// * `identity_known_balance` - The known balance of the identity.
    /// * `platform_version` - The platform version containing fee configuration.
    ///
    /// # Returns
    ///
    /// A validation result. If validation fails, contains an `IdentityInsufficientBalanceError`.
    fn validate_estimated_fee(
        &self,
        identity_known_balance: Credits,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        match platform_version
            .dpp
            .state_transitions
            .min_fee_with_user_fee_increase
        {
            0 => self.validate_estimated_fee_v0(identity_known_balance, platform_version),
            1 => self.validate_estimated_fee_v1(identity_known_balance, platform_version),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "validate_estimated_fee".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

    /// Version 0 of [`Self::validate_estimated_fee`]: the minimum fee, whatever the
    /// `user_fee_increase`.
    fn validate_estimated_fee_v0(
        &self,
        identity_known_balance: Credits,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError>;

    /// Version 1 of [`Self::validate_estimated_fee`], from protocol version 16: the minimum fee
    /// raised by the `user_fee_increase` of the transition. The credits the transition moves are
    /// not raised.
    fn validate_estimated_fee_v1(
        &self,
        identity_known_balance: Credits,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError>;
}
