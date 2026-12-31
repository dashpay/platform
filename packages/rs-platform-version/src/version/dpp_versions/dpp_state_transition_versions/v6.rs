use crate::version::dpp_versions::dpp_state_transition_versions::v5::STATE_TRANSITION_VERSIONS_V5;
use crate::version::dpp_versions::dpp_state_transition_versions::{
    DPPStateTransitionVersions, DocumentTransitionVersions,
    DocumentsBatchTransitionValidationVersions, DocumentsBatchTransitionVersions,
    ShieldedTransitionVersions,
};

/// Protocol version 16 checks multi-item batch content in generation 1. In addition, a
/// state transition may no longer credit a `P2pkh` or a `P2sh` platform address, the two types
/// spent with an ECDSA signature: an output, a change output, a recipient, the output of an
/// unshield, the surplus of an asset lock or the address credited when a shielded identity
/// creation fails. Both types stay spendable as inputs, so their credits can move to a
/// post-quantum address. The shielded withdrawal range is checked after archive pricing
/// when the fee is active. A balance pre-check asks for the minimum fee raised by the
/// `user_fee_increase` of the transition.
pub const STATE_TRANSITION_VERSIONS_V6: DPPStateTransitionVersions = DPPStateTransitionVersions {
    deprecated_output_address_types: Some(0), // changed: P2pkh and P2sh may not be credited
    documents: DocumentTransitionVersions {
        documents_batch_transition: DocumentsBatchTransitionVersions {
            validation: DocumentsBatchTransitionValidationVersions {
                validate_base_structure: 1,
                ..STATE_TRANSITION_VERSIONS_V5
                    .documents
                    .documents_batch_transition
                    .validation
            },
        },
    },
    shielded: ShieldedTransitionVersions {
        validate_withdrawal_structure: 2,
    },
    min_fee_with_user_fee_increase: 1, // changed: raised by the user fee increase
    ..STATE_TRANSITION_VERSIONS_V5
};
