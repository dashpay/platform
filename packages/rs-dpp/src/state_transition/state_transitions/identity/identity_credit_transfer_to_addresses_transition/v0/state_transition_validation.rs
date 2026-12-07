use crate::address_funds::validate_credited_address_types;
use crate::consensus::basic::overflow_error::OverflowError;
use crate::consensus::basic::state_transition::{
    OutputBelowMinimumError, TransitionNoOutputsError, TransitionOverMaxOutputsError,
};
use crate::consensus::basic::BasicError;
use crate::state_transition::identity_credit_transfer_to_addresses_transition::v0::IdentityCreditTransferToAddressesTransitionV0;
use crate::state_transition::StateTransitionStructureValidation;
use crate::validation::SimpleConsensusValidationResult;
use platform_version::version::PlatformVersion;

impl StateTransitionStructureValidation for IdentityCreditTransferToAddressesTransitionV0 {
    fn validate_structure(
        &self,
        platform_version: &PlatformVersion,
    ) -> SimpleConsensusValidationResult {
        // Validate at least one recipient address
        if self.recipient_addresses.is_empty() {
            return SimpleConsensusValidationResult::new_with_error(
                BasicError::TransitionNoOutputsError(TransitionNoOutputsError::new()).into(),
            );
        }

        // Validate maximum recipient addresses
        if self.recipient_addresses.len()
            > platform_version.dpp.state_transitions.max_address_outputs as usize
        {
            return SimpleConsensusValidationResult::new_with_error(
                BasicError::TransitionOverMaxOutputsError(TransitionOverMaxOutputsError::new(
                    self.recipient_addresses.len().min(u16::MAX as usize) as u16,
                    platform_version.dpp.state_transitions.max_address_outputs,
                ))
                .into(),
            );
        }

        let min_output_amount = platform_version
            .dpp
            .state_transitions
            .address_funds
            .min_output_amount;

        // Validate each recipient address amount is at least min_output_amount
        for amount in self.recipient_addresses.values() {
            if *amount < min_output_amount {
                return SimpleConsensusValidationResult::new_with_error(
                    BasicError::OutputBelowMinimumError(OutputBelowMinimumError::new(
                        *amount,
                        min_output_amount,
                    ))
                    .into(),
                );
            }
        }

        // Validate recipient sum doesn't overflow
        let recipient_sum = self
            .recipient_addresses
            .values()
            .try_fold(0u64, |acc, amount| acc.checked_add(*amount));
        if recipient_sum.is_none() {
            return SimpleConsensusValidationResult::new_with_error(
                BasicError::OverflowError(OverflowError::new(
                    "Recipient addresses sum overflow".to_string(),
                ))
                .into(),
            );
        }

        // A recipient may not be a P2PKH or a P2SH address from protocol version 16, types that may
        // no longer receive credits. Added in place: `deprecated_output_address_types` is `None` in
        // the tables of every earlier protocol version, where this refuses nothing and the result
        // is what it was.
        validate_credited_address_types(self.recipient_addresses.keys(), platform_version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address_funds::PlatformAddress;
    use crate::consensus::ConsensusError;
    use assert_matches::assert_matches;
    use std::collections::BTreeMap;

    #[test]
    fn should_return_invalid_result_if_recipient_sum_overflows() {
        let platform_version = PlatformVersion::latest();

        let mut recipient_addresses = BTreeMap::new();
        recipient_addresses.insert(PlatformAddress::P2pkh([1u8; 20]), u64::MAX);
        recipient_addresses.insert(PlatformAddress::P2pkh([2u8; 20]), u64::MAX);

        let transition = IdentityCreditTransferToAddressesTransitionV0 {
            recipient_addresses,
            ..Default::default()
        };

        let result = transition.validate_structure(platform_version);

        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::BasicError(
                BasicError::OverflowError(err)
            )] if err.message() == "Recipient addresses sum overflow"
        );
    }

    #[test]
    fn should_return_invalid_result_if_no_recipients() {
        let platform_version = PlatformVersion::latest();
        let transition = IdentityCreditTransferToAddressesTransitionV0::default();
        let result = transition.validate_structure(platform_version);
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::BasicError(
                BasicError::TransitionNoOutputsError(_)
            )]
        );
    }

    #[test]
    fn should_return_invalid_result_if_too_many_recipients() {
        let platform_version = PlatformVersion::latest();
        let max = platform_version.dpp.state_transitions.max_address_outputs;
        let mut recipient_addresses = BTreeMap::new();
        for i in 0..=max {
            let mut addr = [0u8; 20];
            addr[0] = (i & 0xff) as u8;
            addr[1] = ((i >> 8) & 0xff) as u8;
            recipient_addresses.insert(PlatformAddress::P2pkh(addr), 1_000_000);
        }
        let transition = IdentityCreditTransferToAddressesTransitionV0 {
            recipient_addresses,
            ..Default::default()
        };
        let result = transition.validate_structure(platform_version);
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::BasicError(
                BasicError::TransitionOverMaxOutputsError(_)
            )]
        );
    }

    #[test]
    fn should_return_invalid_result_if_recipient_below_minimum() {
        let platform_version = PlatformVersion::latest();
        let mut recipient_addresses = BTreeMap::new();
        recipient_addresses.insert(PlatformAddress::P2pkh([3u8; 20]), 1);
        let transition = IdentityCreditTransferToAddressesTransitionV0 {
            recipient_addresses,
            ..Default::default()
        };
        let result = transition.validate_structure(platform_version);
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::BasicError(
                BasicError::OutputBelowMinimumError(_)
            )]
        );
    }

    #[test]
    fn should_pass_with_single_valid_recipient() {
        let platform_version = PlatformVersion::latest();
        let min_output = platform_version
            .dpp
            .state_transitions
            .address_funds
            .min_output_amount;
        let mut recipient_addresses = BTreeMap::new();
        recipient_addresses.insert(PlatformAddress::P2pqkh([4u8; 32]), min_output);
        let transition = IdentityCreditTransferToAddressesTransitionV0 {
            recipient_addresses,
            ..Default::default()
        };
        let result = transition.validate_structure(platform_version);
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    fn transfer_to(
        recipients: &[PlatformAddress],
    ) -> IdentityCreditTransferToAddressesTransitionV0 {
        IdentityCreditTransferToAddressesTransitionV0 {
            recipient_addresses: recipients
                .iter()
                .map(|recipient| (*recipient, 1_000_000))
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn should_refuse_a_p2pkh_or_p2sh_recipient() {
        let platform_version = PlatformVersion::latest();
        for recipient in [
            PlatformAddress::P2pkh([4u8; 20]),
            PlatformAddress::P2sh([4u8; 20]),
        ] {
            let result = transfer_to(&[PlatformAddress::P2pqkh([5u8; 32]), recipient])
                .validate_structure(platform_version);
            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::DeprecatedPlatformAddressTypeError(error)
                )] if error.address() == &recipient
            );
        }
    }

    #[test]
    fn should_accept_post_quantum_recipients() {
        let platform_version = PlatformVersion::latest();
        let result = transfer_to(&[
            PlatformAddress::P2pqkh([4u8; 32]),
            PlatformAddress::P2pqsh([5u8; 32]),
        ])
        .validate_structure(platform_version);
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    #[test]
    fn should_accept_p2pkh_and_p2sh_recipients_protocol_version_15() {
        let platform_version = PlatformVersion::get(15).expect("protocol version 15");
        let result = transfer_to(&[
            PlatformAddress::P2pkh([4u8; 20]),
            PlatformAddress::P2sh([5u8; 20]),
        ])
        .validate_structure(platform_version);
        assert!(result.is_valid(), "{:?}", result.errors);
    }
}
