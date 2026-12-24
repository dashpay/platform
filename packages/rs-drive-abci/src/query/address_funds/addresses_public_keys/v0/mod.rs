use crate::error::query::QueryError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::query::response_metadata::CheckpointUsed;
use crate::query::QueryValidationResult;
use dapi_grpc::platform::v0::get_addresses_public_keys_request::GetAddressesPublicKeysRequestV0;
use dapi_grpc::platform::v0::get_addresses_public_keys_response::get_addresses_public_keys_response_v0::{
    self, AddressPublicKey as AddressPublicKeyProto, AddressPublicKeyEntries,
    AddressPublicKeyEntry,
};
use dapi_grpc::platform::v0::get_addresses_public_keys_response::GetAddressesPublicKeysResponseV0;
use dpp::address_funds::PlatformAddress;
use dpp::check_validation_result_with_data;
use dpp::validation::ValidationResult;
use dpp::version::PlatformVersion;
use drive::error::query::QuerySyntaxError;
use drive::util::grove_operations::GroveDBToUse;
use std::collections::BTreeSet;

impl<C> Platform<C> {
    pub(super) fn query_addresses_public_keys_v0(
        &self,
        GetAddressesPublicKeysRequestV0 { addresses, prove }: GetAddressesPublicKeysRequestV0,
        platform_state: &PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<QueryValidationResult<GetAddressesPublicKeysResponseV0>, Error> {
        let max_addresses = platform_version.drive_abci.query.max_returned_elements;
        if addresses.len() > max_addresses as usize {
            return Ok(QueryValidationResult::new_with_error(QueryError::Query(
                QuerySyntaxError::InvalidLimit(format!(
                    "trying to get the public keys of {} addresses, maximum is {}",
                    addresses.len(),
                    max_addresses
                )),
            )));
        }
        // GroveDB cannot prove an empty query; without a proof the answer is just empty.
        if prove && addresses.is_empty() {
            return Ok(QueryValidationResult::new_with_error(
                QueryError::InvalidArgument(
                    "addresses must contain at least one address when requesting a proof"
                        .to_string(),
                ),
            ));
        }
        // Each address is its storage bytes and nothing more, so the key a node reads is the
        // one the client named.
        let addresses: Vec<PlatformAddress> = check_validation_result_with_data!(addresses
            .iter()
            .map(|bytes| {
                PlatformAddress::from_bytes_exact(bytes)
                    .map_err(|e| QueryError::InvalidArgument(format!("invalid address: {}", e)))
            })
            .collect::<Result<Vec<_>, _>>());

        // Before protocol version 16 the Drive reads are not active, which every node at this
        // height shares, so they are refused as a query error rather than an internal one.
        let response =
            if prove {
                let proof = check_validation_result_with_data!(self
                    .drive
                    .prove_address_public_keys(addresses.iter(), None, platform_version,));

                let (grovedb_used, proof) = self.response_proof(
                    platform_state,
                    proof,
                    GroveDBToUse::Current,
                    platform_version,
                )?;

                GetAddressesPublicKeysResponseV0 {
                    result: Some(get_addresses_public_keys_response_v0::Result::Proof(proof)),
                    metadata: Some(self.response_metadata(
                        platform_state,
                        grovedb_used,
                        platform_version,
                    )?),
                }
            } else {
                let mut stored = check_validation_result_with_data!(self
                    .drive
                    .fetch_address_public_keys(addresses.iter(), None, platform_version));

                // One entry per address named, in address order, as a proof gives them.
                let entries = addresses
                    .into_iter()
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .map(|address| AddressPublicKeyEntry {
                        address: address.to_bytes(),
                        public_key: stored.remove(&address).map(|public_key| {
                            // The key is no longer needed, so its bytes move into the answer.
                            let (key_type, data) = public_key.into_parts();
                            AddressPublicKeyProto {
                                key_type: key_type as u32,
                                data: data.0,
                            }
                        }),
                    })
                    .collect();

                GetAddressesPublicKeysResponseV0 {
                    result: Some(
                        get_addresses_public_keys_response_v0::Result::AddressPublicKeyEntries(
                            AddressPublicKeyEntries { entries },
                        ),
                    ),
                    metadata: Some(self.response_metadata(
                        platform_state,
                        CheckpointUsed::Current,
                        platform_version,
                    )?),
                }
            };

        Ok(QueryValidationResult::new_with_data(response))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::tests::{assert_invalid_argument_status, setup_platform};
    use crate::rpc::core::MockCoreRPCLike;
    use dpp::address_funds::AddressPublicKey;
    use dpp::block::block_info::BlockInfo;
    use dpp::dashcore::Network;
    use dpp::identity::KeyType;
    use drive::drive::Drive;
    use drive::error::drive::DriveError as DriveInternalError;
    use drive::error::Error as DriveError;
    use drive::util::batch::drive_op_batch::{AddressFundsOperationType, DriveOperation};
    use std::collections::BTreeMap;

    fn ml_dsa_65_key() -> AddressPublicKey {
        AddressPublicKey::from_private_key(KeyType::ML_DSA_65, &[7; 32])
            .expect("expected an ML-DSA-65 public key")
    }

    fn slh_dsa_key() -> AddressPublicKey {
        AddressPublicKey::from_private_key(KeyType::SLH_DSA_SHA2_128S, &[9; 32])
            .expect("expected an SLH-DSA-SHA2-128s public key")
    }

    /// A P2PQKH address that has not stored its key.
    const WITHOUT_KEY: PlatformAddress = PlatformAddress::P2pqkh([3; 32]);

    /// Addresses of the other types, which never store a key.
    const OTHER_TYPES: [PlatformAddress; 3] = [
        PlatformAddress::P2pkh([10; 20]),
        PlatformAddress::P2sh([11; 20]),
        PlatformAddress::P2pqsh([12; 32]),
    ];

    /// Stores both test keys under their addresses.
    fn store_keys(platform: &Platform<MockCoreRPCLike>, platform_version: &PlatformVersion) {
        let operations = [ml_dsa_65_key(), slh_dsa_key()]
            .into_iter()
            .map(|public_key| {
                DriveOperation::AddressFundsOperation(
                    AddressFundsOperationType::StoreAddressPublicKey {
                        address: public_key.address(),
                        public_key,
                    },
                )
            })
            .collect();
        platform
            .drive
            .apply_drive_operations(
                operations,
                true,
                &BlockInfo::default(),
                None,
                platform_version,
            )
            .expect("expected to store the public keys");
    }

    /// Both stored keys, the P2PQKH address without one and one address of each other type.
    fn mixed_addresses() -> Vec<PlatformAddress> {
        let mut addresses = vec![
            ml_dsa_65_key().address(),
            slh_dsa_key().address(),
            WITHOUT_KEY,
        ];
        addresses.extend(OTHER_TYPES);
        addresses
    }

    fn request(addresses: &[PlatformAddress], prove: bool) -> GetAddressesPublicKeysRequestV0 {
        GetAddressesPublicKeysRequestV0 {
            addresses: addresses.iter().map(PlatformAddress::to_bytes).collect(),
            prove,
        }
    }

    fn entries(response: GetAddressesPublicKeysResponseV0) -> Vec<AddressPublicKeyEntry> {
        match response.result {
            Some(get_addresses_public_keys_response_v0::Result::AddressPublicKeyEntries(
                AddressPublicKeyEntries { entries },
            )) => entries,
            other => panic!("expected the entries, got {:?}", other),
        }
    }

    fn entry(
        address: PlatformAddress,
        public_key: Option<AddressPublicKey>,
    ) -> AddressPublicKeyEntry {
        AddressPublicKeyEntry {
            address: address.to_bytes(),
            public_key: public_key.map(|public_key| AddressPublicKeyProto {
                key_type: public_key.key_type() as u32,
                data: public_key.data().to_vec(),
            }),
        }
    }

    #[test]
    fn should_answer_the_stored_keys_and_no_key_for_the_other_addresses() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);
        store_keys(&platform, version);

        let response = platform
            .query_addresses_public_keys_v0(request(&mixed_addresses(), false), &state, version)
            .expect("expected the query to run")
            .into_data()
            .expect("expected the entries");
        assert!(response.metadata.is_some());

        let mut expected: Vec<_> = mixed_addresses()
            .into_iter()
            .map(|address| (address, None))
            .collect::<BTreeMap<_, _>>()
            .into_iter()
            .map(|(address, public_key)| entry(address, public_key))
            .collect();
        for public_key in [ml_dsa_65_key(), slh_dsa_key()] {
            let address = public_key.address().to_bytes();
            let stored = expected
                .iter_mut()
                .find(|entry| entry.address == address)
                .expect("expected an entry for the stored key");
            *stored = entry(public_key.address(), Some(public_key));
        }
        assert_eq!(entries(response), expected);
    }

    #[test]
    fn should_answer_a_repeated_address_once() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);
        store_keys(&platform, version);
        let with_key = ml_dsa_65_key().address();

        let response = platform
            .query_addresses_public_keys_v0(
                request(&[with_key, WITHOUT_KEY, with_key], false),
                &state,
                version,
            )
            .expect("expected the query to run")
            .into_data()
            .expect("expected the entries");
        let mut expected = vec![
            entry(with_key, Some(ml_dsa_65_key())),
            entry(WITHOUT_KEY, None),
        ];
        expected.sort_by(|a, b| a.address.cmp(&b.address));
        assert_eq!(entries(response), expected);
    }

    #[test]
    fn should_prove_the_stored_keys_and_that_the_other_addresses_have_none() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);
        store_keys(&platform, version);
        let addresses = mixed_addresses();

        let response = platform
            .query_addresses_public_keys_v0(request(&addresses, true), &state, version)
            .expect("expected the query to run")
            .into_data()
            .expect("expected a proof");
        assert!(response.metadata.is_some());
        let Some(get_addresses_public_keys_response_v0::Result::Proof(proof)) = response.result
        else {
            panic!("expected a proof");
        };

        let (root_hash, proved): (_, BTreeMap<PlatformAddress, Option<AddressPublicKey>>) =
            Drive::verify_address_public_keys(
                &proof.grovedb_proof,
                addresses.iter(),
                false,
                version,
            )
            .expect("expected the proof to verify");
        assert_eq!(
            root_hash,
            platform
                .drive
                .grove
                .root_hash(None, &version.drive.grove_version)
                .unwrap()
                .expect("expected the root hash")
        );
        let mut expected: BTreeMap<_, _> =
            addresses.iter().map(|address| (*address, None)).collect();
        for public_key in [ml_dsa_65_key(), slh_dsa_key()] {
            expected.insert(public_key.address(), Some(public_key));
        }
        assert_eq!(proved, expected);
    }

    #[test]
    fn should_prove_a_repeated_address() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);
        store_keys(&platform, version);
        let addresses = [
            ml_dsa_65_key().address(),
            WITHOUT_KEY,
            ml_dsa_65_key().address(),
        ];

        let response = platform
            .query_addresses_public_keys_v0(request(&addresses, true), &state, version)
            .expect("expected the query to run")
            .into_data()
            .expect("expected a proof");
        let Some(get_addresses_public_keys_response_v0::Result::Proof(proof)) = response.result
        else {
            panic!("expected a proof");
        };
        let (_, proved): (_, BTreeMap<PlatformAddress, Option<AddressPublicKey>>) =
            Drive::verify_address_public_keys(
                &proof.grovedb_proof,
                addresses.iter(),
                false,
                version,
            )
            .expect("expected the proof to verify");
        assert_eq!(
            proved,
            [
                (ml_dsa_65_key().address(), Some(ml_dsa_65_key())),
                (WITHOUT_KEY, None)
            ]
            .into()
        );
    }

    /// GroveDB cannot prove an empty query, so asking a proof of an empty list is refused as
    /// the request's fault. Without a proof the answer is just empty.
    #[test]
    fn should_answer_an_empty_list_without_a_proof_and_refuse_to_prove_one() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);

        let response = platform
            .query_addresses_public_keys_v0(request(&[], false), &state, version)
            .expect("expected the query to run")
            .into_data()
            .expect("expected the entries");
        assert!(response.metadata.is_some());
        assert_eq!(entries(response), vec![]);

        assert_invalid_argument_status(platform.query_addresses_public_keys_v0(
            request(&[], true),
            &state,
            version,
        ));
    }

    #[test]
    fn should_refuse_more_addresses_than_max_returned_elements() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);
        let max = version.drive_abci.query.max_returned_elements as usize;
        let addresses = |count: usize| -> Vec<PlatformAddress> {
            (0..count)
                .map(|i| {
                    let mut hash = [0; 32];
                    hash[..8].copy_from_slice(&(i as u64).to_be_bytes());
                    PlatformAddress::P2pqkh(hash)
                })
                .collect()
        };

        for prove in [false, true] {
            let refused = platform
                .query_addresses_public_keys_v0(
                    request(&addresses(max + 1), prove),
                    &state,
                    version,
                )
                .expect("expected the query to run");
            assert!(
                matches!(
                    refused.errors.as_slice(),
                    [QueryError::Query(QuerySyntaxError::InvalidLimit(_))]
                ),
                "prove={prove}: {:?}",
                refused.errors
            );

            let accepted = platform
                .query_addresses_public_keys_v0(request(&addresses(max), prove), &state, version)
                .expect("expected the query to run");
            assert!(accepted.is_valid(), "prove={prove}: {:?}", accepted.errors);
        }
    }

    #[test]
    fn should_refuse_bytes_that_are_not_exactly_one_address() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);
        let mut too_long = WITHOUT_KEY.to_bytes();
        too_long.push(0);

        for bytes in [
            vec![],
            vec![0xFF, 0xFF],
            too_long,
            WITHOUT_KEY.to_bytes()[..20].to_vec(),
        ] {
            let result = platform
                .query_addresses_public_keys_v0(
                    GetAddressesPublicKeysRequestV0 {
                        addresses: vec![WITHOUT_KEY.to_bytes(), bytes.clone()],
                        prove: false,
                    },
                    &state,
                    version,
                )
                .expect("expected the query to run");
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [QueryError::InvalidArgument(message)] if message.contains("invalid address")
                ),
                "{bytes:?}: {:?}",
                result.errors
            );
        }
    }

    #[test]
    fn should_refuse_the_query_before_protocol_version_16() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, Some(15));
        for prove in [false, true] {
            let result = platform
                .query_addresses_public_keys_v0(request(&[WITHOUT_KEY], prove), &state, version)
                .expect("expected the query to run");
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [QueryError::Drive(DriveError::Drive(
                        DriveInternalError::VersionNotActive { .. }
                    ))]
                ),
                "prove={prove}: {:?}",
                result.errors
            );
        }
    }
}
