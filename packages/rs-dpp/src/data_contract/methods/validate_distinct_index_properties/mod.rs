mod v0;

use crate::data_contract::DataContract;
use crate::version::PlatformVersion;
use crate::ProtocolError;

impl DataContract {
    /// Check every submitted index when creating or updating a contract.
    /// Reading a stored contract does not perform this check.
    pub fn validate_distinct_index_properties(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .methods
            .validate_distinct_index_properties
        {
            None => Ok(()),
            Some(0) => self.validate_distinct_index_properties_v0(),
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "DataContract::validate_distinct_index_properties".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }
}
