mod v0;

use crate::data_contract::DataContract;
use crate::version::PlatformVersion;
use crate::ProtocolError;

impl DataContract {
    /// Refuses a contract with a document type that names more other contracts, in its
    /// references and in the roles its permission rules name, than the references of one
    /// document write read (`max_referenced_contracts_per_document`).
    ///
    /// Creating and updating a contract run this. Reading a stored contract, as a node reads
    /// its state and a client reopens a contract it was given, does not: a contract
    /// registered before the rule stays readable.
    pub fn validate_other_contracts_named(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .methods
            .validate_other_contracts_named
        {
            None => Ok(()),
            Some(0) => self.validate_other_contracts_named_v0(platform_version),
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "DataContract::validate_other_contracts_named".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }
}
