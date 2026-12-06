//! The platform address types a state transition may credit.
//!
//! From protocol version 16 a transition may not credit a `P2pkh` or a `P2sh` address. Both
//! stay spendable as inputs, so a balance of at least `min_input_amount` on one can move to a
//! `P2pqkh` or a `P2pqsh` address. A smaller balance cannot be spent from protocol version 16:
//! no input may take less than `min_input_amount`, and the address can no longer be credited up
//! to it. It could only ever be recovered by topping the address up first, which costs more in
//! fees than it recovers, and from protocol version 16 not even that. A wallet migrating should
//! therefore spend each old address's whole balance, with the fee taken from an output, so that
//! no remainder is left behind on it.

mod v0;

use crate::address_funds::credited_address_types::v0::validate_credited_address_types_v0;
use crate::address_funds::PlatformAddress;
use crate::consensus::basic::unsupported_version_error::UnsupportedVersionError;
use crate::consensus::basic::BasicError;
use crate::validation::SimpleConsensusValidationResult;
use platform_version::version::PlatformVersion;

/// Refuses the first of `credited_addresses` whose type may no longer receive credits at
/// `platform_version`. This is the one place the rule lives: every state transition that pays
/// to a platform address calls it from its structure validation with the addresses it pays to,
/// whatever the payment is (an output, a change output, a recipient, the output of an unshield,
/// the surplus of an asset lock, the address credited when a shielded identity creation fails),
/// and never with the addresses it spends from, which stay spendable whatever their type.
///
/// # Parameters
///
/// - `credited_addresses`: the platform addresses the transition credits, in the order the
///   first refused one is reported in.
/// - `platform_version`: selects the rule through `deprecated_output_address_types`. `None`
///   refuses no address type, and 0 (protocol version 16) refuses `P2pkh` and `P2sh`.
///
/// # Returns
///
/// A valid result when every address may be credited, a `DeprecatedPlatformAddressTypeError`
/// naming the first that may not, or an `UnsupportedVersionError` for a version of the rule
/// this software does not know.
pub fn validate_credited_address_types<'a>(
    credited_addresses: impl IntoIterator<Item = &'a PlatformAddress>,
    platform_version: &PlatformVersion,
) -> SimpleConsensusValidationResult {
    match platform_version
        .dpp
        .state_transitions
        .deprecated_output_address_types
    {
        None => SimpleConsensusValidationResult::new(),
        Some(0) => validate_credited_address_types_v0(credited_addresses),
        Some(version) => SimpleConsensusValidationResult::new_with_error(
            BasicError::UnsupportedVersionError(UnsupportedVersionError::new(version, 0, 0)).into(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consensus::ConsensusError;
    use assert_matches::assert_matches;

    fn every_address_type() -> [PlatformAddress; 4] {
        [
            PlatformAddress::P2pkh([1; 20]),
            PlatformAddress::P2sh([2; 20]),
            PlatformAddress::P2pqkh([3; 32]),
            PlatformAddress::P2pqsh([4; 32]),
        ]
    }

    #[test]
    fn should_refuse_p2pkh_and_p2sh_and_accept_the_post_quantum_types_at_the_latest_version() {
        let platform_version = PlatformVersion::latest();
        for address in every_address_type() {
            let result = validate_credited_address_types([&address], platform_version);
            match address {
                PlatformAddress::P2pkh(_) | PlatformAddress::P2sh(_) => assert_matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::DeprecatedPlatformAddressTypeError(error)
                    )] if error.address() == &address
                ),
                PlatformAddress::P2pqkh(_) | PlatformAddress::P2pqsh(_) => {
                    assert!(
                        result.is_valid(),
                        "{address} should be accepted: {result:?}"
                    )
                }
            }
        }
    }

    #[test]
    fn should_accept_every_address_type_at_protocol_version_15() {
        let platform_version = PlatformVersion::get(15).expect("protocol version 15");
        for address in every_address_type() {
            let result = validate_credited_address_types([&address], platform_version);
            assert!(
                result.is_valid(),
                "{address} should be accepted: {result:?}"
            );
        }
    }

    #[test]
    fn should_report_the_first_refused_address_only() {
        let platform_version = PlatformVersion::latest();
        let addresses = [
            PlatformAddress::P2pqkh([3; 32]),
            PlatformAddress::P2sh([2; 20]),
            PlatformAddress::P2pkh([1; 20]),
        ];
        let result = validate_credited_address_types(&addresses, platform_version);
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::BasicError(
                BasicError::DeprecatedPlatformAddressTypeError(error)
            )] if error.address() == &PlatformAddress::P2sh([2; 20])
        );
    }

    #[test]
    fn should_accept_no_credited_address() {
        let result = validate_credited_address_types([], PlatformVersion::latest());
        assert!(result.is_valid());
    }

    #[test]
    fn should_refuse_an_unknown_version_of_the_rule() {
        let mut platform_version = PlatformVersion::latest().clone();
        platform_version
            .dpp
            .state_transitions
            .deprecated_output_address_types = Some(1);
        let result =
            validate_credited_address_types([&PlatformAddress::P2pqkh([3; 32])], &platform_version);
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::BasicError(BasicError::UnsupportedVersionError(error))]
                if error.received_version() == 1
        );
    }
}
