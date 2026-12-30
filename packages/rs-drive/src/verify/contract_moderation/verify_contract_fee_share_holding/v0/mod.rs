use crate::drive::contract::fee_pots::types::{decode_fee_share_holding, ContractFeeShareHolding};
use crate::drive::Drive;
use crate::error::proof::ProofError;
use crate::error::Error;
use crate::verify::grovedb_proof_envelope::require_supported_grovedb_proof_envelope;
use crate::verify::RootHash;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use grovedb::{Element, GroveDb};
use std::collections::BTreeMap;

impl Drive {
    pub(super) fn verify_contract_fee_share_holdings_v0(
        proof: &[u8],
        contract_id: Identifier,
        identity_ids: &[Identifier],
        verify_subset_of_proof: bool,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, BTreeMap<Identifier, ContractFeeShareHolding>), Error> {
        // A quorum signature on the root does not make a V0 envelope's item values
        // trustworthy, and a caller of this verifier may not have checked the envelope
        require_supported_grovedb_proof_envelope(proof, "fee share holding proof")?;
        let keys: Vec<[u8; 32]> = identity_ids.iter().map(|id| id.to_buffer()).collect();
        let path_query = Self::contract_fee_share_holdings_query(contract_id.to_buffer(), &keys);
        let (root_hash, proved_key_values) = if verify_subset_of_proof {
            GroveDb::verify_subset_query(proof, &path_query, &platform_version.drive.grove_version)?
        } else {
            GroveDb::verify_query(proof, &path_query, &platform_version.drive.grove_version)?
        };

        // The query names one key per identity, so the proof holds at most one entry for
        // each: an absent holding has none.
        let mut holdings = BTreeMap::new();
        for (path, key, element) in proved_key_values {
            let holder = identity_ids
                .iter()
                .find(|id| path == path_query.path && key.as_slice() == id.as_slice())
                .ok_or_else(|| {
                    Error::Proof(ProofError::CorruptedProof(
                        "fee share holding proof holds an entry other than the holdings asked for"
                            .to_string(),
                    ))
                })?;
            let Some(element) = element else {
                continue;
            };
            let Element::Item(value, _) = element else {
                return Err(Error::Proof(ProofError::CorruptedProof(
                    "fee share holding is not an item".to_string(),
                )));
            };
            let holding = decode_fee_share_holding(&value).map_err(|description| {
                Error::Proof(ProofError::CorruptedProof(format!(
                    "fee share holding is malformed: {}",
                    description
                )))
            })?;
            if holdings.insert(*holder, holding).is_some() {
                return Err(Error::Proof(ProofError::CorruptedProof(
                    "fee share holding proof holds a holding twice".to_string(),
                )));
            }
        }

        Ok((root_hash, holdings))
    }
}
