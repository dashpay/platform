use crate::consensus::basic::data_contract::{
    DataContractCompiledMaxSizeExceededError, DataContractMaxSerializedSizeExceededError,
};
use crate::prelude::DataContract;
use crate::validation::operations::ProtocolValidationOperation;
use crate::validation::SimpleConsensusValidationResult;
use crate::version::PlatformVersion;
use crate::ProtocolError;

impl DataContract {
    /// Generation 1 of [`DataContract::validate_compiled_size`], protocol version 16: the caps
    /// Drive holds a stored contract to, measured on the bytes Drive measures and in the
    /// order Drive checks them, so validation and storage cannot disagree. A contract held as
    /// typed definitions is stored as them alone (format version 3): its stored bytes are
    /// held to `max_serialized_size`, and to no other cap, since nothing compiled is stored.
    /// A contract held as JSON schemas, one stored before protocol version 16 whose token
    /// configuration is updated, is stored with them and its compiled document types (format
    /// version 2): `max_serialized_size` holds the contract in format version 1, as at
    /// protocol version 15, and `max_compiled_contract_size` the bytes stored. One
    /// serialization serves both caps and is charged per stored byte.
    pub(super) fn validate_compiled_size_v1(
        &self,
        validation_operations: &mut impl Extend<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let (stored, carried_size) =
            self.serialize_to_storage_bytes_with_carried_size(platform_version)?;
        let compiled_size = stored.len() as u64;
        validation_operations.extend(std::iter::once(
            ProtocolValidationOperation::ContractCompiledSizeValidation(compiled_size),
        ));
        let max_serialized_size = platform_version.dpp.contract_versions.max_serialized_size;
        if carried_size as u64 > u64::from(max_serialized_size) {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                DataContractMaxSerializedSizeExceededError::new(
                    carried_size as u64,
                    max_serialized_size,
                )
                .into(),
            ));
        }
        let stored_compiled = self.is_stored_compiled(platform_version);
        if let Some(max_compiled_size) = platform_version
            .system_limits
            .max_compiled_contract_size
            .filter(|max_compiled_size| {
                stored_compiled && compiled_size > u64::from(*max_compiled_size)
            })
        {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                DataContractCompiledMaxSizeExceededError::new(compiled_size, max_compiled_size)
                    .into(),
            ));
        }
        Ok(SimpleConsensusValidationResult::new())
    }
}
