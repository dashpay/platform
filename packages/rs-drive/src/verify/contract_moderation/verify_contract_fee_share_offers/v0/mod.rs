use crate::drive::contract::fee_pots::types::{
    ContractFeeShareOffersQuery, ContractFeeShareSellerOffer,
};
use crate::drive::contract::paths::contract_fee_share_offers_path_vec;
use crate::drive::Drive;
use crate::error::proof::ProofError;
use crate::error::Error;
use crate::verify::grovedb_proof_envelope::require_supported_grovedb_proof_envelope;
use crate::verify::RootHash;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use grovedb::GroveDb;

impl Drive {
    pub(super) fn verify_contract_fee_share_offers_v0(
        proof: &[u8],
        contract_id: Identifier,
        query: &ContractFeeShareOffersQuery,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, Vec<ContractFeeShareSellerOffer>), Error> {
        // A quorum signature on the root does not make a V0 envelope's item values
        // trustworthy, and a caller of this verifier may not have checked the envelope
        require_supported_grovedb_proof_envelope(proof, "fee share offers proof")?;
        Self::check_contract_fee_share_offers_query(query, platform_version)?;
        let path_query = Self::contract_fee_share_offers_query(contract_id.to_buffer(), query);
        let (root_hash, proved_key_values) =
            GroveDb::verify_query(proof, &path_query, &platform_version.drive.grove_version)?;

        let offers_path = contract_fee_share_offers_path_vec(contract_id.as_slice());
        let offers = proved_key_values
            .into_iter()
            .filter_map(|(path, key, element)| element.map(|element| (path, key, element)))
            .map(|(path, key, element)| {
                if path != offers_path {
                    return Err("it holds an entry outside the contract's offers".to_string());
                }
                ContractFeeShareSellerOffer::from_key_element(&key, &element)
            })
            .collect::<Result<Vec<_>, String>>()
            .map_err(|description| {
                Error::Proof(ProofError::CorruptedProof(format!(
                    "contract fee share offers proof is malformed: {description}"
                )))
            })?;

        Ok((root_hash, offers))
    }
}
