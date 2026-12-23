use crate::drive::Drive;
use crate::error::Error;
use crate::query::Query;
use crate::verify::RootHash;
use grovedb::query_result_type::PathKeyOptionalElementTrio;
use grovedb::{Element, GroveDb, PathQuery, SizedQuery};
use grovedb_version::TryIntoVersioned;
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;

impl Drive {
    /// Verifies a proof and returns elements matching keys for a path.
    ///
    /// # Parameters
    ///
    /// - `proof`: A byte slice representing the proof to be verified.
    /// - `path`: The path where elements should be.
    /// - `keys`: The requested keys.
    ///
    /// # Returns
    ///
    /// Returns a `Result` with a tuple of `RootHash` and `BTreeMap<Vec<u8>, Option<Element>>`. The `BTreeMap<Vec<u8>, Option<Element>>`
    /// represent the elements we were trying to fetch.
    ///
    /// # Errors
    ///
    /// Returns an `Error` if:
    ///
    /// - The proof is corrupted.
    /// - The GroveDb query fails.
    #[inline(always)]
    // TODO: Use type alias or struct
    #[allow(clippy::type_complexity)]
    pub(super) fn verify_elements_v0(
        proof: &[u8],
        path: Vec<Vec<u8>>,
        keys: Vec<Vec<u8>>,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, BTreeMap<Vec<u8>, Option<Element>>), Error> {
        // Match prove_elements_v0: Query::default() emits a right-to-left proof.
        // GroveDB verifies that the proof operation family matches this direction.
        let mut query = Query::new_with_direction(false);
        query.insert_keys(keys);
        let path_query = PathQuery::new(path, SizedQuery::new(query, None, None));

        let (root_hash, proved_path_key_values) =
            GroveDb::verify_query_raw(proof, &path_query, &platform_version.drive.grove_version)?;
        let path_key_optional_elements = proved_path_key_values
            .into_iter()
            .map(|pkv| {
                let key_element_pair: PathKeyOptionalElementTrio =
                    pkv.try_into_versioned(&platform_version.drive.grove_version)?;
                Ok((key_element_pair.1, key_element_pair.2))
            })
            .collect::<Result<BTreeMap<Vec<u8>, Option<Element>>, grovedb::Error>>()?;
        Ok((root_hash, path_key_optional_elements))
    }
}

#[cfg(feature = "server")]
#[cfg(test)]
mod tests {
    use super::*;
    use crate::drive::RootTree;
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use bincode::config::standard;
    use dpp::version::PlatformVersion;
    use grovedb::operations::proof::GroveDBProof;

    const STORED_LOW: [u8; 36] = [1; 36];
    const MISSING: [u8; 36] = [2; 36];
    const STORED_HIGH: [u8; 36] = [3; 36];
    const MISSING_FAR: [u8; 36] = [9; 36];

    fn spent_asset_locks_path() -> Vec<Vec<u8>> {
        vec![vec![RootTree::SpentAssetLockTransactions as u8]]
    }

    /// A drive whose spent asset lock tree holds `STORED_LOW` and `STORED_HIGH`.
    fn drive_with_two_spent_asset_locks(platform_version: &PlatformVersion) -> Drive {
        let drive = setup_drive_with_initial_state_structure(None);
        for (key, value) in [(STORED_LOW, vec![]), (STORED_HIGH, vec![7, 7, 7])] {
            drive
                .grove
                .insert(
                    &[[RootTree::SpentAssetLockTransactions as u8].as_slice()],
                    &key,
                    Element::new_item(value),
                    None,
                    None,
                    &platform_version.drive.grove_version,
                )
                .value
                .expect("should insert a spent asset lock");
        }
        drive
    }

    fn root_hash(drive: &Drive, platform_version: &PlatformVersion) -> RootHash {
        drive
            .grove
            .root_hash(None, &platform_version.drive.grove_version)
            .value
            .expect("should read the root hash")
    }

    fn prove(drive: &Drive, key: [u8; 36], platform_version: &PlatformVersion) -> Vec<u8> {
        drive
            .prove_elements(
                spent_asset_locks_path(),
                vec![key.to_vec()],
                None,
                platform_version,
            )
            .expect("should generate proof for elements")
    }

    #[allow(clippy::type_complexity)]
    fn verify(
        proof: &[u8],
        key: [u8; 36],
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, BTreeMap<Vec<u8>, Option<Element>>), Error> {
        Drive::verify_elements(
            proof,
            spent_asset_locks_path(),
            vec![key.to_vec()],
            platform_version,
        )
    }

    #[test]
    fn should_verify_a_missing_key_as_an_empty_result_under_the_state_root() {
        let platform_version = PlatformVersion::latest();
        let drive = drive_with_two_spent_asset_locks(platform_version);

        for key in [MISSING, MISSING_FAR] {
            let proof = prove(&drive, key, platform_version);
            let (verified_root_hash, elements) =
                verify(&proof, key, platform_version).expect("should verify the absence proof");

            assert_eq!(verified_root_hash, root_hash(&drive, platform_version));
            assert!(elements.is_empty());
        }
    }

    #[test]
    fn should_verify_a_missing_key_in_an_empty_tree() {
        let platform_version = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(None);

        let proof = prove(&drive, MISSING, platform_version);
        let (verified_root_hash, elements) =
            verify(&proof, MISSING, platform_version).expect("should verify the absence proof");

        assert_eq!(verified_root_hash, root_hash(&drive, platform_version));
        assert!(elements.is_empty());
    }

    #[test]
    fn should_never_read_a_stored_key_as_missing_from_a_proof_for_another_key() {
        let platform_version = PlatformVersion::latest();
        let drive = drive_with_two_spent_asset_locks(platform_version);

        // Every proof an honest node can produce for a single key of this tree.
        for proved_key in [STORED_LOW, MISSING, STORED_HIGH, MISSING_FAR] {
            let proof = prove(&drive, proved_key, platform_version);

            for (stored_key, stored_value) in [(STORED_LOW, vec![]), (STORED_HIGH, vec![7, 7, 7])] {
                // The proof either does not cover the stored key and is refused, or it does
                // cover it and then it must show the stored value.
                if let Ok((_, elements)) = verify(&proof, stored_key, platform_version) {
                    assert_eq!(
                        elements.get(stored_key.as_slice()),
                        Some(&Some(Element::new_item(stored_value))),
                        "a proof for {proved_key:?} read the stored key {stored_key:?} as missing"
                    );
                }
            }
        }
    }

    #[test]
    fn should_refuse_a_proof_that_does_not_cover_the_requested_key() {
        let platform_version = PlatformVersion::latest();
        let drive = drive_with_two_spent_asset_locks(platform_version);

        // The proof for the lowest key hides everything to the right of it behind hashes.
        let proof = prove(&drive, STORED_LOW, platform_version);

        verify(&proof, STORED_HIGH, platform_version)
            .expect_err("should refuse a stored key the proof does not cover");
        verify(&proof, MISSING_FAR, platform_version)
            .expect_err("should refuse a missing key the proof does not cover");
    }

    #[test]
    fn should_refuse_a_proof_without_the_layer_of_the_queried_tree() {
        let platform_version = PlatformVersion::latest();
        let drive = drive_with_two_spent_asset_locks(platform_version);
        let config = standard().with_big_endian().with_no_limit();

        let proof = prove(&drive, STORED_LOW, platform_version);
        let (mut decoded, _): (GroveDBProof, usize) =
            bincode::decode_from_slice(&proof, config).expect("should decode the proof");
        // Keep the root layer, which shows the tree exists, and drop the layer that
        // shows what is stored in it.
        match &mut decoded {
            GroveDBProof::V0(proof) => proof.root_layer.lower_layers.clear(),
            GroveDBProof::V1(proof) => proof.root_layer.lower_layers.clear(),
        }
        let stripped = bincode::encode_to_vec(&decoded, config).expect("should encode the proof");
        assert_ne!(stripped, proof);

        verify(&stripped, STORED_LOW, platform_version)
            .expect_err("should refuse a proof that omits the queried tree");
    }

    #[test]
    fn should_refuse_a_truncated_or_altered_absence_proof() {
        let platform_version = PlatformVersion::latest();
        let drive = drive_with_two_spent_asset_locks(platform_version);
        let proof = prove(&drive, MISSING, platform_version);
        let expected_root_hash = root_hash(&drive, platform_version);

        for length in 0..proof.len() {
            assert!(
                verify(&proof[..length], MISSING, platform_version).is_err(),
                "a proof cut to {length} bytes verified"
            );
        }

        // Whatever byte changes, the proof is refused, or it no longer leads to the state
        // root the quorum signed, or it still shows the same empty result.
        for index in 0..proof.len() {
            let mut altered = proof.clone();
            altered[index] ^= 0x01;
            if let Ok((verified_root_hash, elements)) = verify(&altered, MISSING, platform_version)
            {
                assert!(
                    verified_root_hash != expected_root_hash || elements.is_empty(),
                    "an altered byte {index} changed the result under the same root"
                );
            }
        }
    }

    #[test]
    fn should_prove_and_verify_elements() {
        let drive = setup_drive_with_initial_state_structure(None);
        let platform_version = PlatformVersion::latest();

        // The initial state structure creates various root trees.
        // We will prove and verify elements at a known path.
        // The balances root tree is at path [RootTree::Balances].
        // After initial setup, the "misc" tree has the total system credits key.
        let path = vec![vec![crate::drive::RootTree::Misc as u8]];
        let keys = vec![crate::drive::balances::TOTAL_SYSTEM_CREDITS_STORAGE_KEY.to_vec()];

        let proof = drive
            .prove_elements(path.clone(), keys.clone(), None, platform_version)
            .expect("should generate proof for elements");

        let (_root_hash, verified_elements) =
            Drive::verify_elements(&proof, path, keys.clone(), platform_version)
                .expect("should verify elements proof");

        // We should get back exactly one entry for the key we queried
        assert_eq!(verified_elements.len(), 1);
        let key = &keys[0];
        assert!(
            verified_elements.contains_key(key),
            "verified elements should contain the requested key"
        );
        // The element should exist (it's initialized during setup)
        assert!(
            verified_elements[key].is_some(),
            "the total system credits element should exist"
        );
    }
}
