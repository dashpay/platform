use crate::state_transition::smart_contract_transition::SmartContractTransition;
use crate::state_transition::FeatureVersioned;
use crate::version::FeatureVersion;

impl FeatureVersioned for SmartContractTransition {
    fn feature_version(&self) -> FeatureVersion {
        match self {
            SmartContractTransition::V0(v0) => v0.feature_version(),
        }
    }
}
