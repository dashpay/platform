use crate::consensus::basic::data_contract::InvalidDescriptionLengthError;
use crate::prelude::DataContract;
use crate::validation::SimpleConsensusValidationResult;
use platform_value::Identifier;
use platform_version::version::PlatformVersion;

/// What the length of a contract's description is counted in.
///
/// Contract create and contract update hold a description to the same two numbers and count
/// differently, at every protocol version that has descriptions. The two agree on ASCII text
/// only. A description of 40 characters taking 160 bytes is refused in a new contract and
/// accepted in an update, and one of 2 characters taking 3 bytes is accepted in a new contract
/// and refused in an update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DescriptionLengthMeasure {
    /// Bytes of UTF-8: how contract create counts.
    Bytes,
    /// Characters (Unicode scalar values): how contract update counts, and how the keyword
    /// search contract's schema bounds the documents that hold the description.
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
    /// - `measure`: what the length is counted in, which differs between the two transitions
    ///   ([`DescriptionLengthMeasure`]).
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
}
