use crate::state_transition::state_transitions;

pub use state_transitions::common_fields::property_names::{
    SIGNATURE, SIGNATURE_PUBLIC_KEY_ID, STATE_TRANSITION_PROTOCOL_VERSION, TRANSITION_TYPE,
};
pub use state_transitions::identity::common_fields::property_names::IDENTITY_ID;

pub const OUTPUT_SCRIPT: &str = "outputScript";
pub const POLICY_COMMITMENT: &str = "policyCommitment";

pub const IDENTIFIER_FIELDS: [&str; 1] = [IDENTITY_ID];
pub const BINARY_FIELDS: [&str; 3] = [SIGNATURE, OUTPUT_SCRIPT, POLICY_COMMITMENT];
pub const U32_FIELDS: [&str; 1] = [STATE_TRANSITION_PROTOCOL_VERSION];
