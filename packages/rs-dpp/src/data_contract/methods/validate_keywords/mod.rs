use crate::consensus::basic::data_contract::{
    DuplicateKeywordsError, InvalidKeywordCharacterError, InvalidKeywordLengthError,
    TooManyKeywordsError,
};
use crate::prelude::DataContract;
use crate::validation::SimpleConsensusValidationResult;
use platform_value::Identifier;
use platform_version::version::PlatformVersion;
use std::collections::HashSet;

impl DataContract {
    /// The rule on a data contract's keywords, which contract create and contract update share:
    /// at most `max_contract_keywords` of them, each taking `min_contract_keyword_length` to
    /// `max_contract_keyword_length` bytes of UTF-8, holding no whitespace and no control
    /// character, and naming no other keyword of the contract again. The first keyword breaking
    /// the rule is refused, for the first of these it breaks.
    ///
    /// # Parameters
    ///
    /// - `keywords`: the keywords the transition carries.
    /// - `contract_id`: the contract the errors name.
    /// - `submitted_contract_id`: the contract an `InvalidKeywordCharacterError` names instead,
    ///   the one the keywords were submitted in. Contract update passes the stored contract's id
    ///   and the submitted one's, which are equal on a node, since it reads the stored contract
    ///   by the submitted id. They differ only for a client that compares two contracts of
    ///   different ids. Contract create has one contract and passes its id for both.
    /// - `platform_version`: holds the limits.
    ///
    /// # Returns
    ///
    /// The validation result, holding the error of the first keyword refused.
    pub fn validate_keywords(
        keywords: &[String],
        contract_id: Identifier,
        submitted_contract_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> SimpleConsensusValidationResult {
        let limits = &platform_version.system_limits;

        if keywords.len() > usize::from(limits.max_contract_keywords) {
            return SimpleConsensusValidationResult::new_with_error(
                TooManyKeywordsError::new(contract_id, keywords.len() as u8).into(),
            );
        }

        let allowed_lengths = usize::from(limits.min_contract_keyword_length)
            ..=usize::from(limits.max_contract_keyword_length);
        let mut seen_keywords = HashSet::new();
        for keyword in keywords {
            if !allowed_lengths.contains(&keyword.len()) {
                return SimpleConsensusValidationResult::new_with_error(
                    InvalidKeywordLengthError::new(contract_id, keyword.to_string()).into(),
                );
            }

            if keyword
                .chars()
                .any(|character| character.is_control() || character.is_whitespace())
            {
                return SimpleConsensusValidationResult::new_with_error(
                    InvalidKeywordCharacterError::new(submitted_contract_id, keyword.to_string())
                        .into(),
                );
            }

            if !seen_keywords.insert(keyword) {
                return SimpleConsensusValidationResult::new_with_error(
                    DuplicateKeywordsError::new(contract_id, keyword.to_string()).into(),
                );
            }
        }

        SimpleConsensusValidationResult::new()
    }
}
