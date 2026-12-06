use crate::version::dpp_versions::dpp_state_transition_versions::v5::STATE_TRANSITION_VERSIONS_V5;
use crate::version::dpp_versions::dpp_state_transition_versions::DPPStateTransitionVersions;

/// Protocol version 16. Identical to [`super::v5::STATE_TRANSITION_VERSIONS_V5`] except that a
/// state transition may no longer credit a `P2pkh` or a `P2sh` platform address, the two types
/// spent with an ECDSA signature: an output, a change output, a recipient, the output of an
/// unshield, the surplus of an asset lock or the address credited when a shielded identity
/// creation fails. Both types stay spendable as inputs, so their credits can move to a
/// post-quantum address.
pub const STATE_TRANSITION_VERSIONS_V6: DPPStateTransitionVersions = DPPStateTransitionVersions {
    deprecated_output_address_types: Some(0), // changed: P2pkh and P2sh may not be credited
    ..STATE_TRANSITION_VERSIONS_V5
};
