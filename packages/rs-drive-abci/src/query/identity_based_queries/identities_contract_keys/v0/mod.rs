use crate::error::query::QueryError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::query::response_metadata::CheckpointUsed;
use crate::query::QueryValidationResult;
use dapi_grpc::platform::v0::get_identities_contract_keys_request::GetIdentitiesContractKeysRequestV0;
use dapi_grpc::platform::v0::get_identities_contract_keys_response::{
    get_identities_contract_keys_response_v0, GetIdentitiesContractKeysResponseV0,
};
use dpp::check_validation_result_with_data;
use dpp::identity::Purpose;
use dpp::platform_value::Bytes32;
use dpp::validation::ValidationResult;
use dpp::version::PlatformVersion;
use drive::error::query::QuerySyntaxError;
use drive::util::grove_operations::GroveDBToUse;

impl<C> Platform<C> {
    #[inline(always)]
    pub(super) fn query_identities_contract_keys_v0(
        &self,
        GetIdentitiesContractKeysRequestV0 {
            identities_ids,
            contract_id,
            document_type_name,
            purposes,
            prove,
        }: GetIdentitiesContractKeysRequestV0,
        platform_state: &PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<QueryValidationResult<GetIdentitiesContractKeysResponseV0>, Error> {
        if identities_ids.len() > platform_version.drive_abci.query.max_returned_elements as usize {
            return Ok(QueryValidationResult::new_with_error(QueryError::Query(
                QuerySyntaxError::InvalidLimit(format!(
                    "trying to get {} identities contract keys, maximum is {}",
                    identities_ids.len(),
                    platform_version.drive_abci.query.max_returned_elements
                )),
            )));
        }
        // GroveDB cannot prove an empty query; without a proof the answer is just empty.
        if prove && identities_ids.is_empty() {
            return Ok(QueryValidationResult::new_with_error(
                QueryError::InvalidArgument(
                    "identities_ids must contain at least one identifier when requesting a proof"
                        .to_string(),
                ),
            ));
        }
        let identities_ids = check_validation_result_with_data!(identities_ids
            .into_iter()
            .map(|identity_id| {
                let identity_id = Bytes32::from_vec(identity_id)
                    .map(|bytes| bytes.0)
                    .map_err(|_| {
                        QueryError::InvalidArgument(
                            "id must be a valid identifier (32 bytes long)".to_string(),
                        )
                    })?;

                Ok(identity_id)
            })
            .collect::<Result<Vec<[u8; 32]>, QueryError>>());

        let contract_id = check_validation_result_with_data!(Bytes32::from_vec(contract_id)
            .map(|bytes| bytes.0)
            .map_err(|_| {
                QueryError::InvalidArgument(
                    "contract_id must be a valid identifier (32 bytes long)".to_string(),
                )
            }));

        // GroveDB cannot prove an empty query; without a proof the answer is just empty.
        if prove && purposes.is_empty() {
            return Ok(QueryValidationResult::new_with_error(
                QueryError::InvalidArgument(
                    "purposes must contain at least one purpose when requesting a proof"
                        .to_string(),
                ),
            ));
        }

        let purposes = check_validation_result_with_data!(purposes
            .into_iter()
            .map(|purpose| {
                if purpose < 0 || purpose > u8::MAX as i32 {
                    return Err(QueryError::Query(QuerySyntaxError::InvalidKeyParameter(
                        "purpose out of bounds".to_string(),
                    )));
                }
                Purpose::try_from(purpose as u8).map_err(|_| {
                    QueryError::Query(QuerySyntaxError::InvalidKeyParameter(format!(
                        "purpose {} not recognized",
                        purpose
                    )))
                })
            })
            .collect::<Result<Vec<Purpose>, QueryError>>());

        let response = if prove {
            let proof = self.drive.prove_identities_contract_keys(
                identities_ids.as_slice(),
                &contract_id,
                document_type_name,
                purposes,
                None,
                &platform_version.drive,
            )?;

            GetIdentitiesContractKeysResponseV0 {
                result: Some(get_identities_contract_keys_response_v0::Result::Proof(
                    self.response_proof(
                        platform_state,
                        proof,
                        GroveDBToUse::Current,
                        platform_version,
                    )
                    .map(|(_, proof)| proof)?,
                )),
                metadata: Some(self.response_metadata(
                    platform_state,
                    CheckpointUsed::Current,
                    platform_version,
                )?),
            }
        } else {
            use get_identities_contract_keys_response_v0::IdentitiesKeys;
            use get_identities_contract_keys_response_v0::IdentityKeys;
            use get_identities_contract_keys_response_v0::PurposeKeys;
            use get_identities_contract_keys_response_v0::Result;

            let keys = self.drive.fetch_identities_contract_keys(
                identities_ids.as_slice(),
                &contract_id,
                document_type_name,
                purposes,
                None,
                platform_version,
            )?;

            let identities_keys = keys
                .iter()
                .map(|(identity_id, keys)| {
                    let keys = keys
                        .iter()
                        .map(|(purpose, key)| PurposeKeys {
                            purpose: *purpose as i32,
                            keys_bytes: vec![key.to_owned()],
                        })
                        .collect::<Vec<PurposeKeys>>();

                    IdentityKeys {
                        identity_id: identity_id.to_vec(),
                        keys,
                    }
                })
                .collect::<Vec<IdentityKeys>>();

            GetIdentitiesContractKeysResponseV0 {
                result: Some(Result::IdentitiesKeys(IdentitiesKeys {
                    entries: identities_keys,
                })),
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
    use crate::query::tests::{assert_invalid_argument_status, setup_platform};
    use dapi_grpc::platform::v0::get_identities_contract_keys_request::GetIdentitiesContractKeysRequestV0;
    use dapi_grpc::platform::v0::get_identities_contract_keys_response::{
        GetIdentitiesContractKeysResponseV0,
    };
    use dpp::block::block_info::BlockInfo;
    use dpp::block::epoch::Epoch;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::contract_bounds::ContractBounds;
    use dpp::identity::{Identity, KeyID, KeyType, Purpose, SecurityLevel};
    use dpp::prelude::{Identifier, IdentityPublicKey};
    use dpp::serialization::PlatformDeserializableUntrusted;
    use drive::util::test_helpers::test_utils::identities::create_test_identity_with_rng;
    use rand::prelude::StdRng;
    use rand::{Rng, SeedableRng};
    use itertools::Itertools;
    use dapi_grpc::platform::v0::get_identities_contract_keys_response::get_identities_contract_keys_response_v0::{IdentitiesKeys, IdentityKeys, Result};
    use dpp::dashcore::Network;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use drive::drive::Drive;

    use crate::error::query::QueryError;
    use drive::error::query::QuerySyntaxError;

    #[test]
    fn test_invalid_identity_id() {
        let (platform, state, platform_version) = setup_platform(None, Network::Testnet, None);

        let request = GetIdentitiesContractKeysRequestV0 {
            identities_ids: vec![vec![0; 8]], // invalid: 8 bytes
            contract_id: vec![1; 32],
            document_type_name: None,
            purposes: vec![Purpose::AUTHENTICATION as i32],
            prove: false,
        };

        let result = platform
            .query_identities_contract_keys_v0(request, &state, platform_version)
            .expect("expected query to succeed");

        assert!(matches!(
            result.errors.as_slice(),
            [QueryError::InvalidArgument(msg)] if msg.contains("id must be a valid identifier (32 bytes long)")
        ));
    }

    #[test]
    fn test_invalid_contract_id() {
        let (platform, state, platform_version) = setup_platform(None, Network::Testnet, None);

        let request = GetIdentitiesContractKeysRequestV0 {
            identities_ids: vec![vec![0; 32]],
            contract_id: vec![1; 8], // invalid: 8 bytes
            document_type_name: None,
            purposes: vec![Purpose::AUTHENTICATION as i32],
            prove: false,
        };

        let result = platform
            .query_identities_contract_keys_v0(request, &state, platform_version)
            .expect("expected query to succeed");

        assert!(matches!(
            result.errors.as_slice(),
            [QueryError::InvalidArgument(msg)] if msg.contains("contract_id must be a valid identifier (32 bytes long)")
        ));
    }

    #[test]
    fn test_invalid_purpose() {
        let (platform, state, platform_version) = setup_platform(None, Network::Testnet, None);

        let request = GetIdentitiesContractKeysRequestV0 {
            identities_ids: vec![vec![0; 32]],
            contract_id: vec![1; 32],
            document_type_name: None,
            purposes: vec![200], // invalid purpose
            prove: false,
        };

        let result = platform
            .query_identities_contract_keys_v0(request, &state, platform_version)
            .expect("expected query to succeed");

        assert!(matches!(
            result.errors.as_slice(),
            [QueryError::Query(QuerySyntaxError::InvalidKeyParameter(msg))] if msg.contains("purpose")
        ));
    }

    #[test]
    fn test_identities_ids_exceeding_max_limit_is_rejected() {
        let (platform, state, platform_version) =
            setup_platform(Some((1, 1)), Network::Testnet, None);
        let max = platform_version.drive_abci.query.max_returned_elements as usize;

        let dashpay = platform
            .drive
            .cache
            .system_data_contracts
            .load_dashpay(platform_version)
            .expect("expected the dashpay system contract");

        let request = GetIdentitiesContractKeysRequestV0 {
            identities_ids: (0..=max).map(|i| vec![i as u8; 32]).collect(),
            contract_id: dashpay.id().to_vec(),
            document_type_name: Some("contactRequest".to_string()),
            purposes: vec![Purpose::ENCRYPTION as i32],
            prove: false,
        };

        let result = platform
            .query_identities_contract_keys_v0(request, &state, platform_version)
            .expect("query should not fail");

        assert!(matches!(
            result.errors.as_slice(),
            [crate::error::query::QueryError::Query(
                drive::error::query::QuerySyntaxError::InvalidLimit(_)
            )]
        ));
    }

    #[test]
    fn test_identities_ids_at_max_limit_is_accepted() {
        let (platform, state, platform_version) =
            setup_platform(Some((1, 1)), Network::Testnet, None);
        let max = platform_version.drive_abci.query.max_returned_elements as usize;

        let dashpay = platform
            .drive
            .cache
            .system_data_contracts
            .load_dashpay(platform_version)
            .expect("expected the dashpay system contract");

        let request = GetIdentitiesContractKeysRequestV0 {
            identities_ids: (0..max).map(|i| vec![i as u8; 32]).collect(),
            contract_id: dashpay.id().to_vec(),
            document_type_name: Some("contactRequest".to_string()),
            purposes: vec![Purpose::ENCRYPTION as i32],
            prove: false,
        };

        let result = platform
            .query_identities_contract_keys_v0(request, &state, platform_version)
            .expect("query should not fail");

        assert!(
            !result.errors.iter().any(|e| matches!(
                e,
                crate::error::query::QueryError::Query(
                    drive::error::query::QuerySyntaxError::InvalidLimit(_)
                )
            )),
            "should not be rejected at exactly the max limit"
        );
    }

    #[test]
    fn test_identities_contract_keys_missing_identity() {
        let (platform, state, platform_version) =
            setup_platform(Some((1, 1)), Network::Testnet, None);

        let dashpay = platform
            .drive
            .cache
            .system_data_contracts
            .load_dashpay(platform_version)
            .expect("expected the dashpay system contract");

        let request = GetIdentitiesContractKeysRequestV0 {
            identities_ids: vec![vec![1; 32]],
            contract_id: dashpay.id().to_vec(),
            document_type_name: Some("contactRequest".to_string()),
            purposes: vec![Purpose::ENCRYPTION as i32, Purpose::DECRYPTION as i32],
            prove: false,
        };

        let result = platform
            .query_identities_contract_keys_v0(request, &state, platform_version)
            .expect("query failed");

        let GetIdentitiesContractKeysResponseV0 { result, .. } =
            result.data.expect("expected data");

        let Result::IdentitiesKeys(IdentitiesKeys { entries: keys }) =
            result.expect("expected result")
        else {
            panic!("expected IdentitiesKeys");
        };

        assert_eq!(keys.len(), 0);
    }

    #[test]
    fn test_identities_contract_keys_missing_identity_proved() {
        let (platform, state, platform_version) =
            setup_platform(Some((1, 1)), Network::Testnet, None);

        let dashpay = platform
            .drive
            .cache
            .system_data_contracts
            .load_dashpay(platform_version)
            .expect("expected the dashpay system contract");

        let identity_ids = vec![vec![1; 32]];

        let request = GetIdentitiesContractKeysRequestV0 {
            identities_ids: identity_ids.clone(),
            contract_id: dashpay.id().to_vec(),
            document_type_name: Some("contactRequest".to_string()),
            purposes: vec![Purpose::ENCRYPTION as i32, Purpose::DECRYPTION as i32],
            prove: true,
        };

        let result = platform
            .query_identities_contract_keys_v0(request, &state, platform_version)
            .expect("query failed");

        let GetIdentitiesContractKeysResponseV0 { result, .. } =
            result.data.expect("expected data");

        let Result::Proof(proof) = result.expect("expected proof") else {
            panic!("expected IdentitiesKeys");
        };

        let (_, results) = Drive::verify_identities_contract_keys(
            proof.grovedb_proof.as_slice(),
            vec![[1u8; 32]].as_slice(),
            dashpay.id().as_bytes(),
            Some("contactRequest".to_string()),
            vec![Purpose::ENCRYPTION, Purpose::DECRYPTION],
            false,
            platform_version,
        )
        .expect("expected to verify proof");

        assert_eq!(results.len(), 1);

        assert_eq!(
            results
                .get(&Identifier::from([1u8; 32]))
                .expect("expected this identifier")
                .values()
                .cloned()
                .collect::<Vec<_>>(),
            vec![None, None]
        );
    }

    #[test]
    fn test_identities_contract_keys_missing_identity_absent_contract() {
        let (platform, state, platform_version) = setup_platform(None, Network::Testnet, None);

        let request = GetIdentitiesContractKeysRequestV0 {
            identities_ids: vec![vec![1; 32]],
            contract_id: vec![2; 32],
            document_type_name: Some("contactRequest".to_string()),
            purposes: vec![Purpose::ENCRYPTION as i32, Purpose::DECRYPTION as i32],
            prove: false,
        };

        let result = platform
            .query_identities_contract_keys_v0(request, &state, platform_version)
            .expect("query failed");

        let GetIdentitiesContractKeysResponseV0 { result, .. } =
            result.data.expect("expected data");

        let Result::IdentitiesKeys(IdentitiesKeys { entries: keys }) =
            result.expect("expected result")
        else {
            panic!("expected IdentitiesKeys");
        };

        assert_eq!(keys.len(), 0);
    }

    #[test]
    fn test_identities_contract_keys_missing_identity_absent_contract_proved() {
        let (platform, state, platform_version) = setup_platform(None, Network::Testnet, None);

        let request = GetIdentitiesContractKeysRequestV0 {
            identities_ids: vec![vec![1; 32]],
            contract_id: vec![2; 32],
            document_type_name: Some("contactRequest".to_string()),
            purposes: vec![Purpose::ENCRYPTION as i32, Purpose::DECRYPTION as i32],
            prove: true,
        };

        let result = platform
            .query_identities_contract_keys_v0(request, &state, platform_version)
            .expect("query failed");

        let GetIdentitiesContractKeysResponseV0 { result, .. } =
            result.data.expect("expected data");

        let Result::Proof(proof) = result.expect("expected proof") else {
            panic!("expected IdentitiesKeys");
        };

        let (_, results) = Drive::verify_identities_contract_keys(
            proof.grovedb_proof.as_slice(),
            vec![[1u8; 32]].as_slice(),
            &[2; 32],
            Some("contactRequest".to_string()),
            vec![Purpose::ENCRYPTION, Purpose::DECRYPTION],
            false,
            platform_version,
        )
        .expect("expected to verify proof");

        assert_eq!(results.len(), 1);

        assert_eq!(
            results
                .get(&Identifier::from([1u8; 32]))
                .expect("expected this identifier")
                .values()
                .cloned()
                .collect::<Vec<_>>(),
            vec![None, None]
        );
    }

    #[test]
    fn test_identities_contract_keys_with_identity_absent_contract() {
        let (platform, state, platform_version) = setup_platform(None, Network::Testnet, None);

        let mut rng = StdRng::seed_from_u64(10);

        let alice_id = rng.gen::<[u8; 32]>();

        // Create alice identity
        let alice = create_test_identity_with_rng(
            &platform.drive,
            alice_id,
            &mut rng,
            None,
            platform_version,
        )
        .expect("expected to create a test identity");

        let request = GetIdentitiesContractKeysRequestV0 {
            identities_ids: vec![alice.id().to_vec()],
            contract_id: vec![2; 32],
            document_type_name: Some("contactRequest".to_string()),
            purposes: vec![Purpose::ENCRYPTION as i32, Purpose::DECRYPTION as i32],
            prove: false,
        };

        let result = platform
            .query_identities_contract_keys_v0(request, &state, platform_version)
            .expect("query failed");

        let GetIdentitiesContractKeysResponseV0 { result, .. } =
            result.data.expect("expected data");

        let Result::IdentitiesKeys(IdentitiesKeys { entries: keys }) =
            result.expect("expected result")
        else {
            panic!("expected IdentitiesKeys");
        };

        assert_eq!(keys.len(), 0);
    }

    #[test]
    fn test_identities_contract_keys_with_identity_absent_contract_proved() {
        let (platform, state, platform_version) = setup_platform(None, Network::Testnet, None);

        let mut rng = StdRng::seed_from_u64(10);

        let alice_id = rng.gen::<[u8; 32]>();

        // Create alice identity
        let alice = create_test_identity_with_rng(
            &platform.drive,
            alice_id,
            &mut rng,
            None,
            platform_version,
        )
        .expect("expected to create a test identity");

        let request = GetIdentitiesContractKeysRequestV0 {
            identities_ids: vec![alice.id().to_vec()],
            contract_id: vec![2; 32],
            document_type_name: Some("contactRequest".to_string()),
            purposes: vec![Purpose::ENCRYPTION as i32, Purpose::DECRYPTION as i32],
            prove: true,
        };

        let result = platform
            .query_identities_contract_keys_v0(request, &state, platform_version)
            .expect("query failed");

        let GetIdentitiesContractKeysResponseV0 { result, .. } =
            result.data.expect("expected data");

        let Result::Proof(proof) = result.expect("expected proof") else {
            panic!("expected IdentitiesKeys");
        };

        let (_, results) = Drive::verify_identities_contract_keys(
            proof.grovedb_proof.as_slice(),
            &[alice.id().to_buffer()],
            &[2; 32],
            Some("contactRequest".to_string()),
            vec![Purpose::ENCRYPTION, Purpose::DECRYPTION],
            false,
            platform_version,
        )
        .expect("expected to verify proof");

        assert_eq!(results.len(), 1);

        assert_eq!(
            results
                .get(&alice.id())
                .expect("expected this identifier")
                .values()
                .cloned()
                .collect::<Vec<_>>(),
            vec![None, None]
        );
    }

    #[test]
    fn test_identities_contract_keys_missing_identity_keys() {
        let (platform, state, platform_version) =
            setup_platform(Some((1, 1)), Network::Testnet, None);

        let dashpay = platform
            .drive
            .cache
            .system_data_contracts
            .load_dashpay(platform_version)
            .expect("expected the dashpay system contract");

        let mut rng = StdRng::seed_from_u64(10);

        let alice_id = rng.gen::<[u8; 32]>();

        // Create alice identity
        let alice = create_test_identity_with_rng(
            &platform.drive,
            alice_id,
            &mut rng,
            None,
            platform_version,
        )
        .expect("expected to create a test identity");

        let request = GetIdentitiesContractKeysRequestV0 {
            identities_ids: vec![alice.id().to_vec()],
            contract_id: dashpay.id().to_vec(),
            document_type_name: Some("contactRequest".to_string()),
            purposes: vec![Purpose::ENCRYPTION as i32, Purpose::DECRYPTION as i32],
            prove: false,
        };

        let result = platform
            .query_identities_contract_keys_v0(request, &state, platform_version)
            .expect("query failed");

        let GetIdentitiesContractKeysResponseV0 { result, .. } =
            result.data.expect("expected data");

        let Result::IdentitiesKeys(IdentitiesKeys { entries: keys }) =
            result.expect("expected result")
        else {
            panic!("expected IdentitiesKeys");
        };

        assert_eq!(keys.len(), 0);
    }

    #[test]
    fn test_identities_contract_keys_missing_identity_keys_proved() {
        let (platform, state, platform_version) =
            setup_platform(Some((1, 1)), Network::Testnet, None);

        let dashpay = platform
            .drive
            .cache
            .system_data_contracts
            .load_dashpay(platform_version)
            .expect("expected the dashpay system contract");

        let mut rng = StdRng::seed_from_u64(10);

        let alice_id = rng.gen::<[u8; 32]>();

        // Create alice identity
        let alice = create_test_identity_with_rng(
            &platform.drive,
            alice_id,
            &mut rng,
            None,
            platform_version,
        )
        .expect("expected to create a test identity");

        let request = GetIdentitiesContractKeysRequestV0 {
            identities_ids: vec![alice.id().to_vec()],
            contract_id: dashpay.id().to_vec(),
            document_type_name: Some("contactRequest".to_string()),
            purposes: vec![Purpose::ENCRYPTION as i32, Purpose::DECRYPTION as i32],
            prove: true,
        };

        let result = platform
            .query_identities_contract_keys_v0(request, &state, platform_version)
            .expect("query failed");

        let GetIdentitiesContractKeysResponseV0 { result, .. } =
            result.data.expect("expected data");

        let Result::Proof(proof) = result.expect("expected proof") else {
            panic!("expected IdentitiesKeys");
        };

        let (_, results) = Drive::verify_identities_contract_keys(
            proof.grovedb_proof.as_slice(),
            &[alice.id().to_buffer()],
            dashpay.id().as_bytes(),
            Some("contactRequest".to_string()),
            vec![Purpose::ENCRYPTION, Purpose::DECRYPTION],
            false,
            platform_version,
        )
        .expect("expected to verify proof");

        assert_eq!(results.len(), 1);

        assert_eq!(
            results
                .get(&alice.id())
                .expect("expected this identifier")
                .values()
                .cloned()
                .collect::<Vec<_>>(),
            vec![None, None]
        );
    }

    #[test]
    fn test_identities_contract_keys() {
        let (platform, state, platform_version) =
            setup_platform(Some((1, 1)), Network::Testnet, None);

        let dashpay = platform
            .drive
            .cache
            .system_data_contracts
            .load_dashpay(platform_version)
            .expect("expected the dashpay system contract");

        // Create alice and bob identities with encryption and decryption keys
        let (alice, bob) = {
            let mut rng = StdRng::seed_from_u64(10);

            let alice_id = rng.gen::<[u8; 32]>();
            let bob_id = rng.gen::<[u8; 32]>();

            // Create alice and bob identities
            let (mut alice, mut bob) = {
                let alice = create_test_identity_with_rng(
                    &platform.drive,
                    alice_id,
                    &mut rng,
                    None,
                    platform_version,
                )
                .expect("expected to create a test identity");

                let bob = create_test_identity_with_rng(
                    &platform.drive,
                    bob_id,
                    &mut rng,
                    None,
                    platform_version,
                )
                .expect("expected to create a test identity");

                (alice, bob)
            };

            // Add keys to alice and bob
            {
                let block = BlockInfo::default_with_epoch(Epoch::new(0).unwrap());
                let db_transaction = platform.drive.grove.start_transaction();

                let mut add_key_to_identity =
                    |identity: &mut Identity, key_id: KeyID, purpose: Purpose| {
                        let (key, _) = IdentityPublicKey::random_key_with_known_attributes(
                            key_id,
                            &mut rng,
                            purpose,
                            SecurityLevel::MEDIUM,
                            KeyType::ECDSA_SECP256K1,
                            Some(ContractBounds::SingleContractDocumentType {
                                id: dashpay.id(),
                                document_type_name: "contactRequest".to_string(),
                            }),
                            platform_version,
                        )
                        .unwrap();

                        platform
                            .drive
                            .add_new_unique_keys_to_identity(
                                identity.id().to_buffer(),
                                vec![key.clone()],
                                &block,
                                true,
                                Some(&db_transaction),
                                platform_version,
                            )
                            .expect("expected to add a new key");

                        identity.public_keys_mut().insert(key.id(), key);
                    };

                add_key_to_identity(&mut alice, 2, Purpose::ENCRYPTION);
                add_key_to_identity(&mut alice, 3, Purpose::DECRYPTION);
                add_key_to_identity(&mut bob, 2, Purpose::ENCRYPTION);
                add_key_to_identity(&mut bob, 3, Purpose::DECRYPTION);

                platform
                    .drive
                    .grove
                    .commit_transaction(db_transaction)
                    .unwrap()
                    .expect("expected to be able to commit a transaction");
            }

            (alice, bob)
        };

        let request = GetIdentitiesContractKeysRequestV0 {
            identities_ids: vec![alice.id().to_vec(), bob.id().to_vec()],
            contract_id: dashpay.id().to_vec(),
            document_type_name: Some("contactRequest".to_string()),
            purposes: vec![Purpose::ENCRYPTION as i32, Purpose::DECRYPTION as i32],
            prove: false,
        };

        let result = platform
            .query_identities_contract_keys_v0(request, &state, platform_version)
            .expect("query failed");

        let GetIdentitiesContractKeysResponseV0 { result, .. } =
            result.data.expect("expected data");

        let Result::IdentitiesKeys(IdentitiesKeys { entries: keys }) =
            result.expect("expected result")
        else {
            panic!("expected IdentitiesKeys");
        };
        fn assert_keys(identity: &Identity, result_keys: &Vec<IdentityKeys>) {
            let identity_keys_result = result_keys
                .iter()
                .find(|key| key.identity_id == identity.id().to_vec());
            assert!(identity_keys_result.is_some());
            let identity_keys_result = identity_keys_result.unwrap();

            let get_expected_keys = |identity: &Identity, purpose: Purpose| {
                identity
                    .public_keys()
                    .iter()
                    .filter(|(_, key)| key.purpose() == purpose)
                    .map(|(key_id, _)| *key_id)
                    .sorted()
                    .collect::<Vec<KeyID>>()
            };

            let get_keys_from_result = |keys: &IdentityKeys, purpose: Purpose| {
                let mut keys_result = keys
                    .keys
                    .iter()
                    .filter(|key| key.purpose == purpose as i32)
                    .fold(vec![], |mut acc, keys| {
                        let keys = keys.keys_bytes.iter().map(|key_bytes| {
                            IdentityPublicKey::deserialize_from_bytes_untrusted(
                                key_bytes.as_slice(),
                            )
                            .unwrap()
                            .id()
                        });
                        acc.extend(keys);
                        acc
                    });

                keys_result.sort();
                keys_result
            };

            let enc_keys_expected = get_expected_keys(identity, Purpose::ENCRYPTION);
            let dec_keys_expected = get_expected_keys(identity, Purpose::DECRYPTION);

            let enc_keys_result = get_keys_from_result(identity_keys_result, Purpose::ENCRYPTION);
            let dec_keys_result = get_keys_from_result(identity_keys_result, Purpose::DECRYPTION);

            assert_eq!(enc_keys_result, enc_keys_expected);
            assert_eq!(dec_keys_result, dec_keys_expected);
        }

        assert_keys(&alice, &keys);
        assert_keys(&bob, &keys);
    }

    #[test]
    fn test_identities_contract_keys_proof() {
        let (platform, state, platform_version) =
            setup_platform(Some((1, 1)), Network::Testnet, None);

        let dashpay = platform
            .drive
            .cache
            .system_data_contracts
            .load_dashpay(platform_version)
            .expect("expected the dashpay system contract");

        let mut rng = StdRng::seed_from_u64(10);

        let alice_id = rng.gen::<[u8; 32]>();
        let alice = create_test_identity_with_rng(
            &platform.drive,
            alice_id,
            &mut rng,
            None,
            platform_version,
        )
        .expect("expected to create a test identity");

        let block = BlockInfo::default_with_epoch(Epoch::new(0).unwrap());

        let (alice_enc_key, _) = IdentityPublicKey::random_key_with_known_attributes(
            2,
            &mut rng,
            Purpose::ENCRYPTION,
            SecurityLevel::MEDIUM,
            KeyType::ECDSA_SECP256K1,
            Some(ContractBounds::SingleContractDocumentType {
                id: dashpay.id(),
                document_type_name: "contactRequest".to_string(),
            }),
            platform_version,
        )
        .unwrap();

        let db_transaction = platform.drive.grove.start_transaction();

        platform
            .drive
            .add_new_unique_keys_to_identity(
                alice.id().to_buffer(),
                vec![alice_enc_key.clone()],
                &block,
                true,
                Some(&db_transaction),
                platform_version,
            )
            .expect("expected to add a new key");
        platform
            .drive
            .grove
            .commit_transaction(db_transaction)
            .unwrap()
            .expect("expected to be able to commit a transaction");

        let request = GetIdentitiesContractKeysRequestV0 {
            identities_ids: vec![alice.id().to_vec()],
            contract_id: dashpay.id().to_vec(),
            document_type_name: Some("contactRequest".to_string()),
            purposes: vec![Purpose::ENCRYPTION as i32, Purpose::DECRYPTION as i32],
            prove: true,
        };

        let result = platform
            .query_identities_contract_keys_v0(request, &state, platform_version)
            .expect("query failed");

        let GetIdentitiesContractKeysResponseV0 { result, .. } =
            result.data.expect("expected data");

        let Result::Proof(proof) = result.expect("expected proof") else {
            panic!("expected IdentitiesKeys");
        };

        let (_, results) = Drive::verify_identities_contract_keys(
            proof.grovedb_proof.as_slice(),
            &[alice.id().to_buffer()],
            dashpay.id().as_bytes(),
            Some("contactRequest".to_string()),
            vec![Purpose::ENCRYPTION, Purpose::DECRYPTION],
            false,
            platform_version,
        )
        .expect("expected to verify proof");

        assert_eq!(
            results
                .get(&alice.id())
                .expect("expected this identifier")
                .values()
                .cloned()
                .collect::<Vec<_>>(),
            vec![Some(alice_enc_key), None]
        );
    }

    #[test]
    fn test_multiple_identities_contract_keys() {
        let (platform, state, platform_version) =
            setup_platform(Some((1, 1)), Network::Testnet, None);

        let dashpay = platform
            .drive
            .cache
            .system_data_contracts
            .load_dashpay(platform_version)
            .expect("expected the dashpay system contract");

        let mut rng = StdRng::seed_from_u64(10);

        let alice_id = rng.gen::<[u8; 32]>();
        let bob_id = rng.gen::<[u8; 32]>();
        let carol_id = rng.gen::<[u8; 32]>();
        let mut alice = create_test_identity_with_rng(
            &platform.drive,
            alice_id,
            &mut rng,
            None,
            platform_version,
        )
        .expect("expected to create a test identity");

        let mut bob = create_test_identity_with_rng(
            &platform.drive,
            bob_id,
            &mut rng,
            None,
            platform_version,
        )
        .expect("expected to create a test identity");

        let carol = create_test_identity_with_rng(
            &platform.drive,
            carol_id,
            &mut rng,
            None,
            platform_version,
        )
        .expect("expected to create a test identity");

        let block = BlockInfo::default_with_epoch(Epoch::new(0).unwrap());

        let (alice_enc_key, _) = IdentityPublicKey::random_key_with_known_attributes(
            2,
            &mut rng,
            Purpose::ENCRYPTION,
            SecurityLevel::MEDIUM,
            KeyType::ECDSA_SECP256K1,
            Some(ContractBounds::SingleContractDocumentType {
                id: dashpay.id(),
                document_type_name: "contactRequest".to_string(),
            }),
            platform_version,
        )
        .unwrap();

        let (alice_dec_key, _) = IdentityPublicKey::random_key_with_known_attributes(
            3,
            &mut rng,
            Purpose::DECRYPTION,
            SecurityLevel::MEDIUM,
            KeyType::ECDSA_SECP256K1,
            Some(ContractBounds::SingleContractDocumentType {
                id: dashpay.id(),
                document_type_name: "contactRequest".to_string(),
            }),
            platform_version,
        )
        .unwrap();

        let (bob_enc_key, _) = IdentityPublicKey::random_key_with_known_attributes(
            2,
            &mut rng,
            Purpose::ENCRYPTION,
            SecurityLevel::MEDIUM,
            KeyType::ECDSA_SECP256K1,
            Some(ContractBounds::SingleContractDocumentType {
                id: dashpay.id(),
                document_type_name: "contactRequest".to_string(),
            }),
            platform_version,
        )
        .unwrap();

        let db_transaction = platform.drive.grove.start_transaction();

        platform
            .drive
            .add_new_unique_keys_to_identity(
                alice.id().to_buffer(),
                vec![alice_enc_key.clone(), alice_dec_key.clone()],
                &block,
                true,
                Some(&db_transaction),
                platform_version,
            )
            .expect("expected to add a new key");

        alice.public_keys_mut().insert(2, alice_enc_key.clone());
        alice.public_keys_mut().insert(3, alice_dec_key.clone());

        platform
            .drive
            .add_new_unique_keys_to_identity(
                bob.id().to_buffer(),
                vec![bob_enc_key.clone()],
                &block,
                true,
                Some(&db_transaction),
                platform_version,
            )
            .expect("expected to add a new key");

        bob.public_keys_mut().insert(2, bob_enc_key.clone());

        platform
            .drive
            .grove
            .commit_transaction(db_transaction)
            .unwrap()
            .expect("expected to be able to commit a transaction");

        let request = GetIdentitiesContractKeysRequestV0 {
            identities_ids: vec![alice.id().to_vec(), bob.id().to_vec(), carol.id().to_vec()],
            contract_id: dashpay.id().to_vec(),
            document_type_name: Some("contactRequest".to_string()),
            purposes: vec![Purpose::ENCRYPTION as i32, Purpose::DECRYPTION as i32],
            prove: false,
        };

        let result = platform
            .query_identities_contract_keys_v0(request, &state, platform_version)
            .expect("query failed");

        let GetIdentitiesContractKeysResponseV0 { result, .. } =
            result.data.expect("expected data");

        let Result::IdentitiesKeys(IdentitiesKeys { entries: keys }) =
            result.expect("expected result")
        else {
            panic!("expected IdentitiesKeys");
        };
        fn assert_keys(identity: &Identity, result_keys: &Vec<IdentityKeys>) {
            let identity_keys_result = result_keys
                .iter()
                .find(|key| key.identity_id == identity.id().to_vec());

            let get_expected_keys = |identity: &Identity, purpose: Purpose| {
                identity
                    .public_keys()
                    .iter()
                    .filter(|(_, key)| key.purpose() == purpose)
                    .map(|(key_id, _)| *key_id)
                    .sorted()
                    .collect::<Vec<KeyID>>()
            };

            let enc_keys_expected = get_expected_keys(identity, Purpose::ENCRYPTION);
            let dec_keys_expected = get_expected_keys(identity, Purpose::DECRYPTION);

            if enc_keys_expected.is_empty()
                && dec_keys_expected.is_empty()
                && identity_keys_result.is_none()
            {
                return;
            }

            let get_keys_from_result = |keys: &IdentityKeys, purpose: Purpose| {
                let mut keys_result = keys
                    .keys
                    .iter()
                    .filter(|key| key.purpose == purpose as i32)
                    .fold(vec![], |mut acc, keys| {
                        let keys = keys.keys_bytes.iter().map(|key_bytes| {
                            IdentityPublicKey::deserialize_from_bytes_untrusted(
                                key_bytes.as_slice(),
                            )
                            .unwrap()
                            .id()
                        });
                        acc.extend(keys);
                        acc
                    });

                keys_result.sort();
                keys_result
            };

            assert!(identity_keys_result.is_some());

            let identity_keys_result = identity_keys_result.unwrap();

            let enc_keys_result = get_keys_from_result(identity_keys_result, Purpose::ENCRYPTION);
            let dec_keys_result = get_keys_from_result(identity_keys_result, Purpose::DECRYPTION);

            assert_eq!(enc_keys_result, enc_keys_expected);
            assert_eq!(dec_keys_result, dec_keys_expected);
        }

        assert_keys(&alice, &keys);
        assert_keys(&bob, &keys);
        assert_keys(&carol, &keys);
    }

    #[test]
    fn test_multiple_identities_contract_keys_proof() {
        let (platform, state, platform_version) =
            setup_platform(Some((1, 1)), Network::Testnet, None);

        let dashpay = platform
            .drive
            .cache
            .system_data_contracts
            .load_dashpay(platform_version)
            .expect("expected the dashpay system contract");

        let mut rng = StdRng::seed_from_u64(10);

        let alice_id = rng.gen::<[u8; 32]>();
        let bob_id = rng.gen::<[u8; 32]>();
        let carol_id = rng.gen::<[u8; 32]>();
        let alice = create_test_identity_with_rng(
            &platform.drive,
            alice_id,
            &mut rng,
            None,
            platform_version,
        )
        .expect("expected to create a test identity");

        let bob = create_test_identity_with_rng(
            &platform.drive,
            bob_id,
            &mut rng,
            None,
            platform_version,
        )
        .expect("expected to create a test identity");

        let carol = create_test_identity_with_rng(
            &platform.drive,
            carol_id,
            &mut rng,
            None,
            platform_version,
        )
        .expect("expected to create a test identity");

        let block = BlockInfo::default_with_epoch(Epoch::new(0).unwrap());

        let (alice_enc_key, _) = IdentityPublicKey::random_key_with_known_attributes(
            2,
            &mut rng,
            Purpose::ENCRYPTION,
            SecurityLevel::MEDIUM,
            KeyType::ECDSA_SECP256K1,
            Some(ContractBounds::SingleContractDocumentType {
                id: dashpay.id(),
                document_type_name: "contactRequest".to_string(),
            }),
            platform_version,
        )
        .unwrap();

        let (alice_dec_key, _) = IdentityPublicKey::random_key_with_known_attributes(
            3,
            &mut rng,
            Purpose::DECRYPTION,
            SecurityLevel::MEDIUM,
            KeyType::ECDSA_SECP256K1,
            Some(ContractBounds::SingleContractDocumentType {
                id: dashpay.id(),
                document_type_name: "contactRequest".to_string(),
            }),
            platform_version,
        )
        .unwrap();

        let (bob_enc_key, _) = IdentityPublicKey::random_key_with_known_attributes(
            2,
            &mut rng,
            Purpose::ENCRYPTION,
            SecurityLevel::MEDIUM,
            KeyType::ECDSA_SECP256K1,
            Some(ContractBounds::SingleContractDocumentType {
                id: dashpay.id(),
                document_type_name: "contactRequest".to_string(),
            }),
            platform_version,
        )
        .unwrap();

        let db_transaction = platform.drive.grove.start_transaction();

        platform
            .drive
            .add_new_unique_keys_to_identity(
                alice.id().to_buffer(),
                vec![alice_enc_key.clone(), alice_dec_key.clone()],
                &block,
                true,
                Some(&db_transaction),
                platform_version,
            )
            .expect("expected to add a new key");

        platform
            .drive
            .add_new_unique_keys_to_identity(
                bob.id().to_buffer(),
                vec![bob_enc_key.clone()],
                &block,
                true,
                Some(&db_transaction),
                platform_version,
            )
            .expect("expected to add a new key");
        platform
            .drive
            .grove
            .commit_transaction(db_transaction)
            .unwrap()
            .expect("expected to be able to commit a transaction");

        let request = GetIdentitiesContractKeysRequestV0 {
            identities_ids: vec![alice.id().to_vec(), bob.id().to_vec(), carol.id().to_vec()],
            contract_id: dashpay.id().to_vec(),
            document_type_name: Some("contactRequest".to_string()),
            purposes: vec![Purpose::ENCRYPTION as i32, Purpose::DECRYPTION as i32],
            prove: true,
        };

        let result = platform
            .query_identities_contract_keys_v0(request, &state, platform_version)
            .expect("query failed");

        let GetIdentitiesContractKeysResponseV0 { result, .. } =
            result.data.expect("expected data");

        let Result::Proof(proof) = result.expect("expected proof") else {
            panic!("expected IdentitiesKeys");
        };

        let (_, results) = Drive::verify_identities_contract_keys(
            proof.grovedb_proof.as_slice(),
            &[
                alice.id().to_buffer(),
                bob.id().to_buffer(),
                carol.id().to_buffer(),
            ],
            dashpay.id().as_bytes(),
            Some("contactRequest".to_string()),
            vec![Purpose::ENCRYPTION, Purpose::DECRYPTION],
            false,
            platform_version,
        )
        .expect("expected to verify proof");

        assert_eq!(
            results
                .get(&alice.id())
                .expect("expected this identifier")
                .values()
                .cloned()
                .collect::<Vec<_>>(),
            vec![Some(alice_enc_key), Some(alice_dec_key)]
        );
        assert_eq!(
            results
                .get(&bob.id())
                .expect("expected this identifier")
                .values()
                .cloned()
                .collect::<Vec<_>>(),
            vec![Some(bob_enc_key), None]
        );
        assert_eq!(
            results
                .get(&carol.id())
                .expect("expected this identifier")
                .values()
                .cloned()
                .collect::<Vec<_>>(),
            vec![None, None]
        );
    }

    /// GroveDB cannot prove an empty query, so asking a proof of an empty list is refused as
    /// the request's fault. Without a proof the answer is just empty.
    #[test]
    fn should_refuse_a_proof_of_an_empty_identity_id_list_as_invalid_argument() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);
        let request = |prove| GetIdentitiesContractKeysRequestV0 {
            identities_ids: vec![],
            contract_id: vec![0; 32],
            document_type_name: None,
            purposes: vec![Purpose::AUTHENTICATION as i32],
            prove,
        };

        let unproved = platform
            .query_identities_contract_keys_v0(request(false), &state, version)
            .expect("expected query to succeed");
        assert!(unproved.is_valid(), "{:?}", unproved.errors);

        assert_invalid_argument_status(platform.query_identities_contract_keys_v0(
            request(true),
            &state,
            version,
        ));
    }

    /// GroveDB cannot prove an empty query, so asking a proof of an empty list is refused as
    /// the request's fault. Without a proof the answer is just empty.
    #[test]
    fn should_refuse_a_proof_of_an_empty_purpose_list_as_invalid_argument() {
        let (platform, state, version) = setup_platform(None, Network::Testnet, None);
        let request = |prove| GetIdentitiesContractKeysRequestV0 {
            identities_ids: vec![vec![1; 32]],
            contract_id: vec![0; 32],
            document_type_name: None,
            purposes: vec![],
            prove,
        };

        let unproved = platform
            .query_identities_contract_keys_v0(request(false), &state, version)
            .expect("expected query to succeed");
        assert!(unproved.is_valid(), "{:?}", unproved.errors);

        assert_invalid_argument_status(platform.query_identities_contract_keys_v0(
            request(true),
            &state,
            version,
        ));
    }
}
