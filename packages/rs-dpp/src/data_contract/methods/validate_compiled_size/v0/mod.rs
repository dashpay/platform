use crate::consensus::basic::data_contract::DataContractCompiledMaxSizeExceededError;
use crate::prelude::DataContract;
use crate::validation::operations::ProtocolValidationOperation;
use crate::validation::SimpleConsensusValidationResult;
use crate::version::PlatformVersion;
use crate::ProtocolError;

impl DataContract {
    /// Generation 0 of [`DataContract::validate_compiled_size`], protocol versions 15 and
    /// before: the compiled size alone.
    pub(super) fn validate_compiled_size_v0(
        &self,
        validation_operations: &mut impl Extend<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let stored_compiled = platform_version
            .dpp
            .contract_versions
            .contract_storage_serialization_version
            >= 2;
        let Some(max_compiled_size) = platform_version.system_limits.max_compiled_contract_size
        else {
            return Ok(SimpleConsensusValidationResult::new());
        };
        if !stored_compiled {
            return Ok(SimpleConsensusValidationResult::new());
        }
        let compiled_size = self.serialize_to_storage_bytes(platform_version)?.len() as u64;
        validation_operations.extend(std::iter::once(
            ProtocolValidationOperation::ContractCompiledSizeValidation(compiled_size),
        ));
        if compiled_size > u64::from(max_compiled_size) {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                DataContractCompiledMaxSizeExceededError::new(compiled_size, max_compiled_size)
                    .into(),
            ));
        }
        Ok(SimpleConsensusValidationResult::new())
    }
}
