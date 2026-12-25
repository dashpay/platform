use crate::address_funds::PlatformAddress;
use crate::consensus::basic::state_transition::DeprecatedPlatformAddressTypeError;
use crate::validation::SimpleConsensusValidationResult;

/// Refuses the first credited `P2pkh` or `P2sh` address, the two types spent with an ECDSA
/// signature (protocol version 16).
#[inline(always)]
pub(super) fn validate_credited_address_types_v0<'a>(
    credited_addresses: impl IntoIterator<Item = &'a PlatformAddress>,
) -> SimpleConsensusValidationResult {
    for address in credited_addresses {
        // Exhaustive on purpose: an address type added later does not compile until it says
        // whether it may be credited.
        let deprecated = match address {
            PlatformAddress::P2pkh(_) | PlatformAddress::P2sh(_) => true,
            PlatformAddress::P2pqkh(_) | PlatformAddress::P2pqsh(_) => false,
        };
        if deprecated {
            return SimpleConsensusValidationResult::new_with_error(
                DeprecatedPlatformAddressTypeError::new(*address).into(),
            );
        }
    }
    SimpleConsensusValidationResult::new()
}
