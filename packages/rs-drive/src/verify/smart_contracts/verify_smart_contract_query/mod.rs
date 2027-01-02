mod v0;

use crate::error::Error;
use crate::query::smart_contract_query::{SmartContractDriveQuery, SmartContractQueryResult};
use crate::verify::RootHash;
use dpp::version::PlatformVersion;

impl SmartContractDriveQuery {
    /// Verifies the proof of an answer, by the generation of the records it reads
    /// (`smart_contract`, not active before protocol version 17).
    ///
    /// # Returns
    /// The root hash the proof leads to, which the caller checks against a signed one, and the
    /// answer.
    pub fn verify_proof(
        &self,
        proof: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, SmartContractQueryResult), Error> {
        self.check_generation("verify_smart_contract_query", platform_version)?;
        self.verify_proof_v0(proof, false, platform_version)
    }

    /// Verifies the answer as a part of a proof that shows more.
    pub(crate) fn verify_proof_part(
        &self,
        proof: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, SmartContractQueryResult), Error> {
        self.check_generation("verify_smart_contract_query", platform_version)?;
        self.verify_proof_v0(proof, true, platform_version)
    }
}
