use crate::drive::votes::emergency_switch::paths::pro_tx_hash_from_emergency_switch_flip_key;
use crate::error::proof::ProofError;
use crate::error::Error;
use crate::query::emergency_switch_query::EmergencySwitchFlipsDriveQuery;
use crate::verify::bounded_decode::decode_emergency_switch_flip;
use crate::verify::RootHash;
use dpp::voting::emergency_switch::EvonodeEmergencySwitchFlip;
use grovedb::GroveDb;
use platform_version::version::PlatformVersion;

impl EmergencySwitchFlipsDriveQuery {
    /// Version 0: the prover's own path query, the keys that start with the switch's id.
    #[inline(always)]
    pub(super) fn verify_emergency_switch_flips_proof_v0(
        &self,
        proof: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, Vec<EvonodeEmergencySwitchFlip>), Error> {
        let path_query = self.construct_path_query();
        let (root_hash, proved_key_values) =
            GroveDb::verify_query(proof, &path_query, &platform_version.drive.grove_version)?;
        let flips = proved_key_values
            .into_iter()
            .filter_map(|(_, key, maybe_element)| maybe_element.map(|element| (key, element)))
            .map(|(key, element)| {
                let pro_tx_hash = pro_tx_hash_from_emergency_switch_flip_key(self.switch, &key)
                    .ok_or(Error::Proof(ProofError::CorruptedProof(
                        "the proof holds a key that is not a flip of the queried emergency switch"
                            .to_string(),
                    )))?;
                let flip = decode_emergency_switch_flip(&element.into_item_bytes()?)?;
                Ok((pro_tx_hash, flip))
            })
            .collect::<Result<Vec<_>, Error>>()?;
        Ok((root_hash, flips))
    }
}
