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
    /// Drive holds a stored contract to, measured by the function Drive measures them with
    /// ([`DataContract::serialize_to_storage_bytes_with_capped_sizes`]) and checked in the
    /// order Drive checks them, so validation and storage cannot disagree.
    ///
    /// `max_serialized_size` holds the contract without compiled document types: the stored
    /// bytes of a contract held as typed definitions, which is stored as them alone (format
    /// version 3), and the contract in format version 1, as at protocol version 15, for one
    /// held as JSON schemas, one stored before protocol version 16 whose token configuration
    /// is updated, which is stored with them and its compiled document types (format version
    /// 2).
    ///
    /// `max_compiled_contract_size` then holds the contract with its compiled document types,
    /// in whichever form it is held: the bytes stored for a contract held as schemas, and for
    /// one held as definitions its stored bytes plus the bytes its compiled document types
    /// encode to, which are measured and stored nowhere. A definition shared through `$defs`
    /// is stored once and built into every document type that refers to it, so this cap, not
    /// the first, bounds what a contract builds to. The measure is charged per byte of that
    /// size.
    pub(super) fn validate_compiled_size_v1(
        &self,
        validation_operations: &mut impl Extend<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let stored = self.serialize_to_storage_bytes_with_capped_sizes(platform_version)?;
        let carried_size = stored.carried_size;
        let compiled_size = stored.compiled_size as u64;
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
        if let Some(max_compiled_size) = Self::compiled_size_cap_v1(platform_version)
            .filter(|max_compiled_size| compiled_size > u64::from(*max_compiled_size))
        {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                DataContractCompiledMaxSizeExceededError::new(compiled_size, max_compiled_size)
                    .into(),
            ));
        }
        Ok(SimpleConsensusValidationResult::new())
    }

    /// The cap generation 1 holds a contract to at `platform_version`:
    /// `max_compiled_contract_size`, wherever it is set.
    pub(super) fn compiled_size_cap_v1(platform_version: &PlatformVersion) -> Option<u32> {
        platform_version.system_limits.max_compiled_contract_size
    }
}
