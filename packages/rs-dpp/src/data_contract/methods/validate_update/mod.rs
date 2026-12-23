use crate::block::block_info::BlockInfo;
use crate::prelude::DataContract;
use platform_version::version::PlatformVersion;

mod common;
mod definitions;
mod v0;
mod v1;
mod v2;
mod v3;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
pub use definitions::DataContractDefinitions;
pub use v0::*;

impl DataContractUpdateValidationMethodsV0 for DataContract {
    fn validate_update(
        &self,
        data_contract: &DataContract,
        block_info: &BlockInfo,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .methods
            .validate_update
        {
            0 => self.validate_update_v0(data_contract, block_info, platform_version),
            1 => self.validate_update_v1(data_contract, block_info, platform_version),
            2 => self.validate_update_v2(data_contract, block_info, platform_version),
            3 => self.validate_update_v3(data_contract, block_info, platform_version),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DataContract::validate_update".to_string(),
                known_versions: vec![0, 1, 2, 3],
                received: version,
            }),
        }
    }
}
