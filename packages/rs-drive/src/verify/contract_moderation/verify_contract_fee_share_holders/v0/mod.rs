use crate::drive::contract::fee_pots::types::{
    ContractFeeShareHolder, ContractFeeShareHoldersQuery,
};
use crate::drive::contract::paths::contract_fee_share_holdings_path_vec;
use crate::drive::Drive;
use crate::error::proof::ProofError;
use crate::error::Error;
use crate::verify::grovedb_proof_envelope::require_supported_grovedb_proof_envelope;
use crate::verify::RootHash;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use grovedb::GroveDb;

impl Drive {
    pub(super) fn verify_contract_fee_share_holders_v0(
        proof: &[u8],
        contract_id: Identifier,
        query: &ContractFeeShareHoldersQuery,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, Vec<ContractFeeShareHolder>), Error> {
        // A quorum signature on the root does not make a V0 envelope's item values
        // trustworthy, and a caller of this verifier may not have checked the envelope
        require_supported_grovedb_proof_envelope(proof, "fee share holders proof")?;
        Self::check_contract_fee_share_holders_query(query, platform_version)?;
        let path_query = Self::contract_fee_share_holders_query(contract_id.to_buffer(), query);
        let (root_hash, proved_key_values) =
            GroveDb::verify_query(proof, &path_query, &platform_version.drive.grove_version)?;

        let holdings_path = contract_fee_share_holdings_path_vec(contract_id.as_slice());
        let holders = proved_key_values
            .into_iter()
            .filter_map(|(path, key, element)| element.map(|element| (path, key, element)))
            .map(|(path, key, element)| {
                if path != holdings_path {
                    return Err("it holds an entry outside the contract's holdings".to_string());
                }
                ContractFeeShareHolder::from_key_element(&key, &element)
            })
            .collect::<Result<Vec<_>, String>>()
            .map_err(|description| {
                Error::Proof(ProofError::CorruptedProof(format!(
                    "contract fee share holders proof is malformed: {description}"
                )))
            })?;

        Ok((root_hash, holders))
    }
}
