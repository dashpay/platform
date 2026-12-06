mod v0;
mod v1;

#[cfg(test)]
mod tests;

use crate::prelude::DataContract;
use crate::validation::operations::ProtocolValidationOperation;
use crate::validation::SimpleConsensusValidationResult;
use crate::version::PlatformVersion;
use crate::ProtocolError;

impl DataContract {
    /// Holds the contract to the sizes a node stores a contract at, versioned on
    /// `validate_compiled_size`.
    ///
    /// Generation 0 refuses a contract a node would store compiled
    /// (`contract_storage_serialization_version` 2, from protocol version 15) whose compiled
    /// bytes are over `max_compiled_contract_size`, with a
    /// `DataContractCompiledMaxSizeExceededError`: compiling turns a contract into more bytes
    /// than its schemas take, and only the format transitions carry is capped by
    /// `max_serialized_size`. It refuses, compiles and records nothing where contracts are not
    /// stored compiled. Generation 1 (protocol version 16) also refuses a contract over the
    /// size Drive stores a contract at, as Drive measures it
    /// ([`DataContract::serialize_to_storage_bytes_with_capped_sizes`]), with a
    /// `DataContractMaxSerializedSizeExceededError`: the contract without compiled document
    /// types, which for a contract held as typed definitions is the bytes it is stored as
    /// (format version 3). It then holds every contract to `max_compiled_contract_size` on
    /// its size with its compiled document types: the bytes stored for a contract held as
    /// schemas, and for one held as definitions, which is stored without them, its stored
    /// bytes plus the bytes its compiled document types encode to.
    ///
    /// # Parameters
    ///
    /// - `validation_operations`: where the compile and serialization it takes is recorded,
    ///   charged per compiled byte.
    /// - `platform_version`: selects the generation and the caps.
    ///
    /// # Returns
    ///
    /// The validation result, holding the size error where the contract is over a cap.
    pub fn validate_compiled_size(
        &self,
        validation_operations: &mut impl Extend<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .methods
            .validate_compiled_size
        {
            0 => self.validate_compiled_size_v0(validation_operations, platform_version),
            1 => self.validate_compiled_size_v1(validation_operations, platform_version),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DataContract::validate_compiled_size".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

    /// The compiled size [`Self::validate_compiled_size`] holds a contract to at
    /// `platform_version`: `max_compiled_contract_size` where it checks the compiled size, and
    /// `None` where it checks none. Generation 0 checks it only where a contract is stored
    /// compiled (`contract_storage_serialization_version` 2 and after), generation 1 wherever
    /// the cap is set.
    ///
    /// For a check that must refuse no contract `validate_compiled_size` accepts: a mempool
    /// that stops building a contract once it is past this cap
    /// ([`Self::try_from_carried_format_for_mempool`]).
    pub fn compiled_size_cap(
        platform_version: &PlatformVersion,
    ) -> Result<Option<u32>, ProtocolError> {
        let max_compiled_size = platform_version.system_limits.max_compiled_contract_size;
        match platform_version
            .dpp
            .contract_versions
            .methods
            .validate_compiled_size
        {
            0 => Ok(max_compiled_size.filter(|_| {
                platform_version
                    .dpp
                    .contract_versions
                    .contract_storage_serialization_version
                    >= 2
            })),
            1 => Ok(max_compiled_size),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DataContract::compiled_size_cap".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

    /// [`Self::validate_compiled_size`] as an error: a contract over a cap refused with its
    /// size error as a `ProtocolError::ConsensusError`, as a contract parse refuses one, for
    /// the callers that turn parse errors into the transition's refusal.
    ///
    /// # Parameters
    ///
    /// As [`Self::validate_compiled_size`].
    ///
    /// # Returns
    ///
    /// `Ok(())` where the contract fits, the size error otherwise.
    pub fn ensure_compiled_size(
        &self,
        validation_operations: &mut impl Extend<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        match self
            .validate_compiled_size(validation_operations, platform_version)?
            .errors
            .into_iter()
            .next()
        {
            Some(error) => Err(ProtocolError::ConsensusError(Box::new(error))),
            None => Ok(()),
        }
    }
}
