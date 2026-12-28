mod v0;

use crate::prelude::DataContract;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use dashcore::Network;
use platform_version::version::PlatformVersion;

impl DataContract {
    /// Holds the tokens an update adds to the rules of a token of a new contract: its names and
    /// decimals, the groups its rules name, its perpetual distribution and a possible recipient
    /// for new tokens. `self` is the contract as it is stored.
    ///
    /// A token the contract already has is taken as it is: an update may not change it
    /// ([`DataContract::validate_update`]), and a rule may be newer or stricter than when the
    /// token was stored, so the contract stays updatable. The rules every stored token meets
    /// are checked by the update's basic structure, for all tokens.
    ///
    /// # Parameters
    ///
    /// - `new_data_contract`: the contract the update would store.
    /// - `network`: the shortest interval of a perpetual distribution depends on it.
    /// - `platform_version`: selects the generation; `None` there refuses nothing, as basic
    ///   structure checks these rules for every token before protocol version 16.
    ///
    /// # Returns
    ///
    /// The first refusal, or a valid result.
    pub fn validate_added_tokens(
        &self,
        new_data_contract: &DataContract,
        network: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .methods
            .validate_added_tokens
        {
            None => Ok(SimpleConsensusValidationResult::new()),
            Some(0) => self.validate_added_tokens_v0(new_data_contract, network, platform_version),
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "DataContract::validate_added_tokens".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }
}
