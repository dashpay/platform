use crate::state_transition::private_document_create_from_shielded_pool_transition::v1::PrivateDocumentCreateFromShieldedPoolTransitionV1;
use crate::state_transition::FeatureVersioned;
use crate::version::FeatureVersion;

impl FeatureVersioned for PrivateDocumentCreateFromShieldedPoolTransitionV1 {
    fn feature_version(&self) -> FeatureVersion {
        1
    }
}
