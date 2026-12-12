use crate::state_transition::private_document_create_from_shielded_pool_transition::v1::PrivateDocumentCreateFromShieldedPoolTransitionV1;
use crate::state_transition::StateTransitionFieldTypes;

impl StateTransitionFieldTypes for PrivateDocumentCreateFromShieldedPoolTransitionV1 {
    fn signature_property_paths() -> Vec<&'static str> {
        vec![]
    }

    fn identifiers_property_paths() -> Vec<&'static str> {
        vec![]
    }

    fn binary_property_paths() -> Vec<&'static str> {
        vec![]
    }
}
