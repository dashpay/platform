use crate::error::proof::ProofError;
use crate::error::Error;
use crate::query::emergency_switch_query::EmergencySwitchStatusesDriveQuery;
use crate::verify::bounded_decode::decode_emergency_switch_status;
use crate::verify::RootHash;
use dpp::voting::emergency_switch::{EmergencySwitch, EmergencySwitchStatus};
use grovedb::GroveDb;
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;

impl EmergencySwitchStatusesDriveQuery {
    /// Version 0: the prover's own path query, every key of the statuses tree.
    #[inline(always)]
    pub(super) fn verify_emergency_switch_statuses_proof_v0(
        &self,
        proof: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, BTreeMap<EmergencySwitch, EmergencySwitchStatus>), Error> {
        let path_query = self.construct_path_query();
        let (root_hash, proved_key_values) =
            GroveDb::verify_query(proof, &path_query, &platform_version.drive.grove_version)?;
        let statuses = proved_key_values
            .into_iter()
            .filter_map(|(_, key, maybe_element)| maybe_element.map(|element| (key, element)))
            .map(|(key, element)| {
                let switch = EmergencySwitch::from_storage_key(&key)
                    .ok_or(Error::Proof(ProofError::CorruptedProof(
                    "the proof holds a status for an emergency switch this software does not know"
                        .to_string(),
                )))?;
                let status = decode_emergency_switch_status(&element.into_item_bytes()?)?;
                Ok((switch, status))
            })
            .collect::<Result<BTreeMap<_, _>, Error>>()?;
        Ok((root_hash, statuses))
    }
}
