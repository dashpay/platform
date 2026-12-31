use crate::drive::Drive;
use crate::error::proof::ProofError;
use crate::error::Error;
use crate::verify::RootHash;
use dpp::address_funds::{AddressPublicKey, PlatformAddress};
use grovedb::{Element, GroveDb};
use platform_version::version::PlatformVersion;

impl Drive {
    pub(super) fn verify_address_public_keys_v0<
        'a,
        I: IntoIterator<Item = &'a PlatformAddress>,
        T: FromIterator<(PlatformAddress, Option<AddressPublicKey>)>,
    >(
        proof: &[u8],
        addresses: I,
        verify_subset_of_proof: bool,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, T), Error> {
        let path_query = Self::public_keys_for_addresses_query(addresses);

        let (root_hash, proved_key_values) = if verify_subset_of_proof {
            GroveDb::verify_subset_query_with_absence_proof(
                proof,
                &path_query,
                &platform_version.drive.grove_version,
            )?
        } else {
            GroveDb::verify_query_with_absence_proof(
                proof,
                &path_query,
                &platform_version.drive.grove_version,
            )?
        };

        let values = proved_key_values
            .into_iter()
            .map(|(_path, key, element)| {
                let address = PlatformAddress::from_bytes(&key).map_err(|e| {
                    Error::Proof(ProofError::CorruptedProof(format!(
                        "failed to deserialize PlatformAddress: {}",
                        e
                    )))
                })?;

                let public_key = element
                    .map(|element| {
                        let Element::Item(stored_bytes, _) = element else {
                            return Err(Error::Proof(ProofError::CorruptedProof(
                                "expected an item element for a stored address public key"
                                    .to_string(),
                            )));
                        };
                        let public_key = AddressPublicKey::from_storage_bytes(&stored_bytes)
                            .map_err(|e| {
                                Error::Proof(ProofError::CorruptedProof(format!(
                                    "failed to read a stored address public key: {}",
                                    e
                                )))
                            })?;
                        if public_key.address() != address {
                            return Err(Error::Proof(ProofError::CorruptedProof(
                                "a stored address public key does not hash to its address"
                                    .to_string(),
                            )));
                        }
                        Ok(public_key)
                    })
                    .transpose()?;

                Ok((address, public_key))
            })
            .collect::<Result<T, Error>>()?;

        Ok((root_hash, values))
    }
}

#[cfg(test)]
mod tests {
    use crate::drive::Drive;
    use crate::util::batch::drive_op_batch::{AddressFundsOperationType, DriveOperation};
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::address_funds::{AddressPublicKey, PlatformAddress};
    use dpp::block::block_info::BlockInfo;
    use dpp::identity::KeyType;
    use dpp::version::PlatformVersion;
    use std::collections::BTreeMap;

    /// Where the bytes of a public key start in a proof that holds it.
    fn public_key_bytes_in(proof: &[u8], public_key_data: &[u8]) -> usize {
        proof
            .windows(public_key_data.len())
            .position(|window| window == public_key_data)
            .expect("expected the proof to hold the stored public key")
    }

    #[test]
    fn should_prove_and_verify_a_stored_public_key_and_the_absence_of_one() {
        let platform_version = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(None);
        let public_key = AddressPublicKey::from_private_key(KeyType::ML_DSA_65, &[7; 32])
            .expect("expected a public key");
        let with_key = public_key.address();
        let with_key_data = public_key.data().to_vec();
        let without_key = PlatformAddress::P2pqkh([3; 32]);
        drive
            .apply_drive_operations(
                vec![DriveOperation::AddressFundsOperation(
                    AddressFundsOperationType::StoreAddressPublicKey {
                        address: with_key,
                        public_key: public_key.clone(),
                    },
                )],
                true,
                &BlockInfo::default(),
                None,
                platform_version,
            )
            .expect("expected to store the public key");

        let addresses = [with_key, without_key];
        let proof = drive
            .prove_address_public_keys(addresses.iter(), None, platform_version)
            .expect("expected a proof");
        let (root_hash, proved): (_, BTreeMap<PlatformAddress, Option<AddressPublicKey>>) =
            Drive::verify_address_public_keys(&proof, addresses.iter(), false, platform_version)
                .expect("expected the proof to verify");
        assert_eq!(
            root_hash,
            drive
                .grove
                .root_hash(None, &platform_version.drive.grove_version)
                .unwrap()
                .expect("root hash")
        );
        assert_eq!(
            proved,
            [(with_key, Some(public_key)), (without_key, None)].into()
        );

        // A proof whose stored key was changed commits to another state, or does not verify.
        let key_bytes = public_key_bytes_in(&proof, &with_key_data);
        let mut changed = proof.clone();
        changed[key_bytes] ^= 0x01;
        let verified: Result<(_, BTreeMap<PlatformAddress, Option<AddressPublicKey>>), _> =
            Drive::verify_address_public_keys(&changed, addresses.iter(), false, platform_version);
        assert!(
            verified.map_or(true, |(changed_root_hash, _)| changed_root_hash
                != root_hash)
        );
    }
}
