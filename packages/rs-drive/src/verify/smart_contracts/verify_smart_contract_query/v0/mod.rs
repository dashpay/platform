use crate::error::Error;
use crate::query::smart_contract_query::{SmartContractDriveQuery, SmartContractQueryResult};
use crate::verify::RootHash;
use dpp::version::PlatformVersion;
use grovedb::GroveDb;

impl SmartContractDriveQuery {
    #[inline(always)]
    pub(super) fn verify_proof_v0(
        &self,
        proof: &[u8],
        verify_subset_of_proof: bool,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, SmartContractQueryResult), Error> {
        let path_query = self.construct_path_query(platform_version)?;
        let grove_version = &platform_version.drive.grove_version;
        let (root_hash, proved) = if verify_subset_of_proof {
            GroveDb::verify_subset_query(proof, &path_query, grove_version)?
        } else {
            GroveDb::verify_query(proof, &path_query, grove_version)?
        };
        let elements = proved
            .into_iter()
            .filter_map(|(path, key, element)| element.map(|element| (path, key, element)))
            .collect();
        Ok((root_hash, self.answer(elements)?))
    }
}
