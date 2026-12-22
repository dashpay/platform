use crate::state_transition::smart_contract_transition::v0::SmartContractTransitionV0;
use crate::state_transition::FeatureVersioned;
use crate::version::FeatureVersion;

impl FeatureVersioned for SmartContractTransitionV0 {
    fn feature_version(&self) -> FeatureVersion {
        0
    }
}
