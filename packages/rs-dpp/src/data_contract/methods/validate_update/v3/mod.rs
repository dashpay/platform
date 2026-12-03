use crate::block::block_info::BlockInfo;
use crate::data_contract::DataContract;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

impl DataContract {
    /// Generation 3 (protocol version 16): the rules of generation 2, in its order, read from
    /// the typed definitions of the two contracts where both are held as definitions
    /// ([`DataContract::validate_update_from_definitions`]), with no JSON schema written.
    ///
    /// From protocol version 16 the contract an update carries is built from definitions, and
    /// a contract is stored as definitions, so both are held as definitions for every contract
    /// stored from that version on.
    ///
    /// A contract stored before protocol version 16 is read back holding JSON schemas, and its
    /// update is judged by generation 2, as it was: against the schemas the definitions of the
    /// contract the update carries write back to, which are written here. Generation 2 also
    /// refuses an update of a stored schema that names a key twice, which only a stored
    /// schema can do. This case ends when the contracts stored before protocol version 16
    /// are rewritten as definitions, at which point generation 2 is no longer reached from
    /// here.
    #[inline(always)]
    pub(super) fn validate_update_v3(
        &self,
        new_data_contract: &DataContract,
        block_info: &BlockInfo,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        match (
            self.held_definitions(),
            new_data_contract.held_definitions(),
        ) {
            (Some(definitions), Some(new_definitions)) => self.validate_update_from_definitions(
                definitions,
                new_data_contract,
                new_definitions,
                block_info,
                platform_version,
            ),
            _ => self.validate_update_v2(new_data_contract, block_info, platform_version),
        }
    }
}
