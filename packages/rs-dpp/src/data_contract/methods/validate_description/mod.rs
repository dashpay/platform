use crate::consensus::basic::data_contract::InvalidDescriptionLengthError;
use crate::prelude::DataContract;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_value::Identifier;
use platform_version::version::PlatformVersion;

/// What the length of a contract's description is counted in.
///
/// Contract update counts characters at every protocol version, and contract create from
/// protocol version 16. Contract create counted bytes from 9, the first with descriptions, to
/// 15, so [`Self::Bytes`] stays for the blocks of those versions. The two agree on ASCII text
/// only: a description of 40 characters taking 160 bytes is too long in bytes and within the
/// limits in characters, and one of 2 characters taking 3 bytes is too short in characters and
/// within the limits in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DescriptionLengthMeasure {
    /// Bytes of UTF-8: how contract create counts up to protocol version 15.
    Bytes,
    /// Characters (Unicode scalar values): how contract update counts, contract create from
    /// protocol version 16, and the keyword search contract's schema, which bounds the documents
    /// that hold the description.
    Characters,
}

impl DescriptionLengthMeasure {
    fn length_of(self, description: &str) -> usize {
        match self {
            Self::Bytes => description.len(),
            Self::Characters => description.chars().count(),
        }
    }
}

impl DataContract {
    /// The rule on a data contract's description, which contract create and contract update
    /// share: `min_contract_description_length` to `max_contract_description_length` long,
    /// counted in what `measure` says.
    ///
    /// # Parameters
    ///
    /// - `description`: the description the transition carries.
    /// - `contract_id`: the contract the error names.
    /// - `measure`: what the length is counted in, which contract update gives itself and
    ///   [`Self::validate_new_contract_description`] selects for contract create.
    /// - `platform_version`: holds the limits.
    ///
    /// # Returns
    ///
    /// The validation result, holding an `InvalidDescriptionLengthError` for a description out
    /// of the limits.
    pub fn validate_description(
        description: &str,
        contract_id: Identifier,
        measure: DescriptionLengthMeasure,
        platform_version: &PlatformVersion,
    ) -> SimpleConsensusValidationResult {
        let limits = &platform_version.system_limits;
        let allowed_lengths = usize::from(limits.min_contract_description_length)
            ..=usize::from(limits.max_contract_description_length);

        if !allowed_lengths.contains(&measure.length_of(description)) {
            return SimpleConsensusValidationResult::new_with_error(
                InvalidDescriptionLengthError::new(contract_id, description.to_string()).into(),
            );
        }

        SimpleConsensusValidationResult::new()
    }

    /// [`Self::validate_description`] of a new contract, counted in what the protocol version
    /// counts it in, versioned on `validate_new_contract_description`: generation 0 counts bytes
    /// of UTF-8 and generation 1 (protocol version 16) characters.
    ///
    /// # Parameters
    ///
    /// - `description`: the description the contract create transition carries.
    /// - `contract_id`: the contract the error names.
    /// - `platform_version`: selects the generation and holds the limits.
    ///
    /// # Returns
    ///
    /// The validation result, holding an `InvalidDescriptionLengthError` for a description out
    /// of the limits; an error for a generation that does not exist.
    pub fn validate_new_contract_description(
        description: &str,
        contract_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let measure = match platform_version
            .dpp
            .contract_versions
            .methods
            .validate_new_contract_description
        {
            0 => DescriptionLengthMeasure::Bytes,
            1 => DescriptionLengthMeasure::Characters,
            version => {
                return Err(ProtocolError::UnknownVersionMismatch {
                    method: "DataContract::validate_new_contract_description".to_string(),
                    known_versions: vec![0, 1],
                    received: version,
                })
            }
        };
        Ok(Self::validate_description(
            description,
            contract_id,
            measure,
            platform_version,
        ))
    }
}
