mod fetch_full_identities;
mod fetch_full_identity;
mod fetch_identity_with_keys;

#[cfg(feature = "server")]
#[cfg(test)]
mod tests {

    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;

    mod large_keys {
        use super::*;
        use dpp::block::block_info::BlockInfo;
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::identity::accessors::IdentityGettersV0;
        use dpp::identity::contract_bounds::ContractBounds;
        use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dpp::identity::{
            Identity, IdentityPublicKey, IdentityV0, KeyType, Purpose, SecurityLevel,
        };
        use dpp::platform_value::Identifier;
        use dpp::tests::fixtures::get_dashpay_contract_fixture;
        use dpp::util::ml_dsa_65;
        use dpp::version::PlatformVersion;
        use std::collections::BTreeMap;

        /// This contract-bound ML_DSA_65 key encodes to 1,996 bytes but exhausted the old
        /// 2,000-byte decode budget, which counts each varint field at its native width rather
        /// than its encoded length. It is written, and Drive must read it back unchanged with
        /// the identity that holds it.
        #[test]
        fn should_read_back_a_contract_bound_ml_dsa_65_key() {
            let drive = setup_drive_with_initial_state_structure(None);
            let platform_version = PlatformVersion::latest();
            let contract = get_dashpay_contract_fixture(None, 1, platform_version.protocol_version)
                .data_contract_owned();
            drive
                .apply_contract(
                    &contract,
                    BlockInfo::default(),
                    true,
                    None,
                    None,
                    platform_version,
                )
                .expect("expected to apply the contract");

            let (master_key, _) = IdentityPublicKey::random_ecdsa_master_authentication_key(
                0,
                Some(14),
                platform_version,
            )
            .expect("expected a key");
            let bound_key: IdentityPublicKey = IdentityPublicKeyV0 {
                id: 1,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                contract_bounds: Some(ContractBounds::SingleContract { id: contract.id() }),
                key_type: KeyType::ML_DSA_65,
                read_only: false,
                data: ml_dsa_65::public_key_from_seed(&[7; 32]).into(),
                disabled_at: None,
            }
            .into();
            let identity: Identity = IdentityV0 {
                id: Identifier::from([9; 32]),
                public_keys: BTreeMap::from([(0, master_key), (1, bound_key.clone())]),
                balance: 1_000_000,
                revision: 0,
            }
            .into();

            drive
                .add_new_identity(
                    identity.clone(),
                    false,
                    &BlockInfo::default(),
                    true,
                    None,
                    platform_version,
                )
                .expect("expected to add the identity");

            let fetched = drive
                .fetch_full_identity(identity.id().to_buffer(), None, platform_version)
                .expect("expected to read the identity's keys")
                .expect("expected the identity");
            assert_eq!(fetched.public_keys().get(&1), Some(&bound_key));
            assert_eq!(fetched, identity);
        }
    }

    mod fetch_full_identities {
        use super::*;
        use dpp::block::block_info::BlockInfo;
        use dpp::identity::accessors::IdentityGettersV0;
        use dpp::identity::Identity;
        use dpp::version::PlatformVersion;
        use std::collections::BTreeMap;

        #[test]
        fn should_get_full_identities() {
            let drive = setup_drive_with_initial_state_structure(None);
            let platform_version = PlatformVersion::latest();

            let identities: BTreeMap<[u8; 32], Option<Identity>> =
                Identity::random_identities(10, 3, Some(14), platform_version)
                    .expect("expected to get random identities")
                    .into_iter()
                    .map(|identity| (identity.id().to_buffer(), Some(identity)))
                    .collect();

            for identity in identities.values() {
                drive
                    .add_new_identity(
                        identity.as_ref().unwrap().clone(),
                        false,
                        &BlockInfo::default(),
                        true,
                        None,
                        platform_version,
                    )
                    .expect("expected to add an identity");
            }
            let fetched_identities = drive
                .fetch_full_identities(
                    identities.keys().copied().collect::<Vec<_>>().as_slice(),
                    None,
                    platform_version,
                )
                .expect("should get identities");

            assert_eq!(identities, fetched_identities);
        }
    }

    mod fetch_full_identities_additional {
        use super::*;
        use dpp::block::block_info::BlockInfo;
        use dpp::identity::accessors::IdentityGettersV0;
        use dpp::identity::Identity;
        use dpp::version::PlatformVersion;

        #[test]
        fn should_return_none_for_non_existent_ids_in_batch() {
            let drive = setup_drive_with_initial_state_structure(None);
            let platform_version = PlatformVersion::latest();

            let identity = Identity::random_identity(3, Some(14), platform_version)
                .expect("expected a random identity");

            drive
                .add_new_identity(
                    identity.clone(),
                    false,
                    &BlockInfo::default(),
                    true,
                    None,
                    platform_version,
                )
                .expect("expected to add an identity");

            let non_existent_id = [0xffu8; 32];
            let ids = vec![identity.id().to_buffer(), non_existent_id];
            let fetched = drive
                .fetch_full_identities(&ids, None, platform_version)
                .expect("should get identities");

            assert_eq!(fetched.len(), 2);
            assert!(fetched[&identity.id().to_buffer()].is_some());
            assert!(fetched[&non_existent_id].is_none());
        }

        #[test]
        fn should_return_empty_map_for_empty_input() {
            let drive = setup_drive_with_initial_state_structure(None);
            let platform_version = PlatformVersion::latest();

            let fetched = drive
                .fetch_full_identities(&[], None, platform_version)
                .expect("should get empty result");

            assert!(fetched.is_empty());
        }
    }

    mod fetch_full_identity {
        use super::*;
        use dpp::block::block_info::BlockInfo;
        use dpp::identity::accessors::IdentityGettersV0;
        use dpp::identity::Identity;
        use dpp::version::PlatformVersion;

        #[test]
        fn should_return_none_if_identity_is_not_present() {
            let drive = setup_drive_with_initial_state_structure(None);

            let platform_version = PlatformVersion::latest();

            let identity = drive
                .fetch_full_identity(
                    [
                        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                        0, 0, 0, 0, 0, 0, 0,
                    ],
                    None,
                    platform_version,
                )
                .expect("should return none");

            assert!(identity.is_none());
        }

        #[test]
        fn should_get_a_full_identity() {
            let drive = setup_drive_with_initial_state_structure(None);
            let platform_version = PlatformVersion::latest();

            let identity = Identity::random_identity(3, Some(14), platform_version)
                .expect("expected a random identity");

            let identity_id = identity.id().to_buffer();
            drive
                .add_new_identity(
                    identity.clone(),
                    false,
                    &BlockInfo::default(),
                    true,
                    None,
                    platform_version,
                )
                .expect("expected to add an identity");
            let fetched_identity = drive
                .fetch_full_identity(identity_id, None, platform_version)
                .expect("should not error when fetching an identity")
                .expect("should find an identity");

            assert_eq!(identity, fetched_identity);
        }
    }

    mod fetch_full_identity_with_costs {
        use super::*;
        use dpp::block::block_info::BlockInfo;
        use dpp::block::epoch::Epoch;
        use dpp::identity::accessors::IdentityGettersV0;
        use dpp::identity::Identity;
        use dpp::version::PlatformVersion;

        #[test]
        fn should_return_none_with_fee_for_non_existent_identity() {
            let drive = setup_drive_with_initial_state_structure(None);
            let platform_version = PlatformVersion::latest();
            let epoch = Epoch::new(0).expect("expected epoch");

            let (identity, fee) = drive
                .fetch_full_identity_with_costs([0u8; 32], &epoch, None, platform_version)
                .expect("should return none with fee");

            assert!(identity.is_none());
            assert!(fee.processing_fee > 0);
        }

        #[test]
        fn should_return_identity_with_fee_for_existing_identity() {
            let drive = setup_drive_with_initial_state_structure(None);
            let platform_version = PlatformVersion::latest();
            let epoch = Epoch::new(0).expect("expected epoch");

            let identity = Identity::random_identity(3, Some(14), platform_version)
                .expect("expected a random identity");

            drive
                .add_new_identity(
                    identity.clone(),
                    false,
                    &BlockInfo::default(),
                    true,
                    None,
                    platform_version,
                )
                .expect("expected to add an identity");

            let (fetched_identity, fee) = drive
                .fetch_full_identity_with_costs(
                    identity.id().to_buffer(),
                    &epoch,
                    None,
                    platform_version,
                )
                .expect("should return identity with fee");

            assert_eq!(fetched_identity.unwrap(), identity);
            assert!(fee.processing_fee > 0);
        }
    }

    mod fetch_full_identity_operations {
        use super::*;
        use crate::fees::op::LowLevelDriveOperation;
        use dpp::block::block_info::BlockInfo;
        use dpp::identity::accessors::IdentityGettersV0;
        use dpp::identity::Identity;
        use dpp::version::PlatformVersion;

        #[test]
        fn should_return_none_for_non_existent_identity_operations() {
            let drive = setup_drive_with_initial_state_structure(None);
            let platform_version = PlatformVersion::latest();
            let mut drive_operations: Vec<LowLevelDriveOperation> = vec![];

            let identity = drive
                .fetch_full_identity_operations(
                    [0u8; 32],
                    None,
                    &mut drive_operations,
                    platform_version,
                )
                .expect("should return none");

            assert!(identity.is_none());
            assert!(!drive_operations.is_empty());
        }

        #[test]
        fn should_return_identity_and_record_operations() {
            let drive = setup_drive_with_initial_state_structure(None);
            let platform_version = PlatformVersion::latest();

            let identity = Identity::random_identity(3, Some(14), platform_version)
                .expect("expected a random identity");

            drive
                .add_new_identity(
                    identity.clone(),
                    false,
                    &BlockInfo::default(),
                    true,
                    None,
                    platform_version,
                )
                .expect("expected to add an identity");

            let mut drive_operations: Vec<LowLevelDriveOperation> = vec![];
            let fetched_identity = drive
                .fetch_full_identity_operations(
                    identity.id().to_buffer(),
                    None,
                    &mut drive_operations,
                    platform_version,
                )
                .expect("should return identity")
                .expect("should have identity");

            assert_eq!(fetched_identity, identity);
            assert!(!drive_operations.is_empty());
        }
    }

    mod fetch_full_identity_with_transaction {
        use crate::config::DriveConfig;
        use crate::util::test_helpers::setup::setup_drive;
        use dpp::block::block_info::BlockInfo;
        use dpp::identity::accessors::IdentityGettersV0;
        use dpp::identity::Identity;
        use dpp::version::PlatformVersion;

        #[test]
        fn should_fetch_identity_within_transaction() {
            let drive = setup_drive(Some(DriveConfig {
                batching_consistency_verification: true,
                ..Default::default()
            }));
            let platform_version = PlatformVersion::latest();

            let transaction = drive.grove.start_transaction();
            drive
                .create_initial_state_structure(Some(&transaction), platform_version)
                .expect("should create root tree");

            let identity = Identity::random_identity(3, Some(42), platform_version)
                .expect("expected a random identity");

            drive
                .add_new_identity(
                    identity.clone(),
                    false,
                    &BlockInfo::default(),
                    true,
                    Some(&transaction),
                    platform_version,
                )
                .expect("expected to add identity");

            let fetched = drive
                .fetch_full_identity(
                    identity.id().to_buffer(),
                    Some(&transaction),
                    platform_version,
                )
                .expect("should not error")
                .expect("should find identity in transaction");

            assert_eq!(fetched, identity);

            let fetched_outside = drive
                .fetch_full_identity(identity.id().to_buffer(), None, platform_version)
                .expect("should not error");

            assert!(fetched_outside.is_none());
        }
    }
}
