use crate::drive::Drive;
use crate::error::Error;
use crate::state_transition_action::identity::identity_credit_withdrawal::v0::IdentityCreditWithdrawalTransitionActionV0;
use crate::state_transition_action::identity::identity_credit_withdrawal::IdentityCreditWithdrawalTransitionAction;
use dpp::block::block_info::BlockInfo;
use dpp::fee::fee_result::FeeResult;
use dpp::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
use dpp::validation::ConsensusValidationResult;
use grovedb::TransactionArg;
use platform_version::version::PlatformVersion;

impl IdentityCreditWithdrawalTransitionAction {
    /// try from an identity credit withdrawal
    pub fn try_from_identity_credit_withdrawal(
        drive: &Drive,
        tx: TransactionArg,
        identity_credit_withdrawal: &IdentityCreditWithdrawalTransition,
        block_info: &BlockInfo,
        transfer_key_read_fee: &mut FeeResult,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<Self>, Error> {
        match identity_credit_withdrawal {
            IdentityCreditWithdrawalTransition::V0(v0) => {
                Ok(ConsensusValidationResult::new_with_data(
                    IdentityCreditWithdrawalTransitionActionV0::from_identity_credit_withdrawal_v0(
                        v0,
                        block_info.time_ms,
                    )
                    .into(),
                ))
            }
            IdentityCreditWithdrawalTransition::V1(v1) => {
                IdentityCreditWithdrawalTransitionActionV0::try_from_identity_credit_withdrawal_v1(
                    drive,
                    tx,
                    v1,
                    block_info,
                    transfer_key_read_fee,
                    platform_version,
                )
                .map(|consensus_validation_result| {
                    consensus_validation_result.map(|withdrawal| withdrawal.into())
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::consensus::state::state_error::StateError;
    use dpp::consensus::ConsensusError;
    use dpp::document::DocumentV0Getters;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::core_script::CoreScript;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
    use dpp::platform_value::btreemap_extensions::BTreeValueMapHelper;
    use dpp::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;

    #[derive(Debug, PartialEq)]
    enum Destination {
        Script(Vec<u8>),
        Disabled(u32),
        Missing,
        Unsupported,
    }

    fn hash(id: u32) -> [u8; 20] {
        let mut hash = [0; 20];
        hash[..4].copy_from_slice(&id.to_be_bytes());
        hash
    }

    fn resolve(
        ids: impl IntoIterator<Item = u32>,
        enabled: &[u32],
        last_type: KeyType,
        platform_version: &PlatformVersion,
    ) -> Destination {
        let drive = setup_drive_with_initial_state_structure(None);
        let mut identity = Identity::random_identity(1, Some(64), platform_version).unwrap();
        let mut ids = ids.into_iter().peekable();
        while let Some(id) = ids.next() {
            let key_type = if ids.peek().is_none() {
                last_type
            } else {
                KeyType::ECDSA_HASH160
            };
            identity.add_public_keys([IdentityPublicKeyV0 {
                id,
                key_type,
                purpose: Purpose::TRANSFER,
                security_level: SecurityLevel::CRITICAL,
                read_only: false,
                contract_bounds: None,
                data: if key_type == KeyType::ECDSA_SECP256K1 {
                    vec![2; 33]
                } else {
                    hash(id).to_vec()
                }
                .into(),
                disabled_at: (!enabled.contains(&id)).then_some(1),
            }
            .into()]);
        }
        let identity_id = identity.id();
        let block = BlockInfo::default();
        drive
            .add_new_identity(identity, true, &block, true, None, platform_version)
            .unwrap();
        let transition =
            IdentityCreditWithdrawalTransition::V1(IdentityCreditWithdrawalTransitionV1 {
                identity_id,
                nonce: 1,
                amount: 0,
                core_fee_per_byte: 0,
                pooling: Default::default(),
                output_script: None,
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: Default::default(),
            });
        let result = IdentityCreditWithdrawalTransitionAction::try_from_identity_credit_withdrawal(
            &drive,
            None,
            &transition,
            &block,
            &mut FeeResult::default(),
            platform_version,
        )
        .unwrap();
        match (result.data, result.errors.as_slice()) {
            (Some(IdentityCreditWithdrawalTransitionAction::V0(action)), []) => {
                Destination::Script(
                    action
                        .prepared_withdrawal_document
                        .properties()
                        .get_bytes("outputScript")
                        .unwrap(),
                )
            }
            (
                None,
                [ConsensusError::StateError(StateError::IdentityPublicKeyIsDisabledError(error))],
            ) => Destination::Disabled(error.public_key_index()),
            (None, [ConsensusError::StateError(StateError::MissingTransferKeyError(_))]) => {
                Destination::Missing
            }
            (
                None,
                [ConsensusError::StateError(
                    StateError::NoTransferKeyForCoreWithdrawalAvailableError(_),
                )],
            ) => Destination::Unsupported,
            other => panic!("unexpected withdrawal result {other:?}"),
        }
    }

    #[test]
    fn should_resolve_the_destination_at_protocol_version_15_as_before_the_lookup_moved() {
        let version = PlatformVersion::get(15).unwrap();
        let p2pkh = |id| Destination::Script(CoreScript::new_p2pkh(hash(id)).to_bytes());
        for (ids, enabled, expected) in [
            (0..=6, vec![1], p2pkh(1)),
            (0..=7, vec![1], Destination::Disabled(7)),
            (0..=7, vec![0], Destination::Disabled(7)),
            (249..=256, vec![256], Destination::Disabled(255)),
            (255..=256, vec![255, 256], p2pkh(255)),
            (255..=256, vec![256], p2pkh(256)),
            (0..=255, vec![255], p2pkh(255)),
            (0..=256, vec![256], Destination::Disabled(255)),
            (0..=256, vec![255], p2pkh(255)),
            (0..=3, vec![], Destination::Disabled(3)),
            (0..=0, vec![0], p2pkh(0)),
        ] {
            assert_eq!(
                resolve(ids, &enabled, KeyType::ECDSA_HASH160, version),
                expected
            );
        }
        assert_eq!(
            resolve(0..=200, &[3, 9, 200], KeyType::ECDSA_HASH160, version),
            p2pkh(200)
        );
        assert_eq!(
            resolve([], &[], KeyType::ECDSA_HASH160, version),
            Destination::Missing
        );
        assert_eq!(
            resolve([1], &[1], KeyType::BIP13_SCRIPT_HASH, version),
            Destination::Script(CoreScript::new_p2sh(hash(1)).to_bytes())
        );
        assert_eq!(
            resolve([1, 2], &[1, 2], KeyType::ECDSA_SECP256K1, version),
            Destination::Unsupported
        );
    }

    #[test]
    fn should_pay_the_script_of_a_script_hash_key() {
        assert_eq!(
            resolve(
                [1],
                &[1],
                KeyType::BIP13_SCRIPT_HASH,
                PlatformVersion::latest()
            ),
            Destination::Script(CoreScript::new_p2sh(hash(1)).to_bytes())
        );
    }

    #[test]
    fn should_pay_the_script_of_a_key_hash_key() {
        assert_eq!(
            resolve(
                [255, 256],
                &[255, 256],
                KeyType::ECDSA_HASH160,
                PlatformVersion::latest()
            ),
            Destination::Script(CoreScript::new_p2pkh(hash(256)).to_bytes())
        );
    }

    #[test]
    fn should_refuse_a_signing_type_transfer_key_as_before() {
        assert_eq!(
            resolve(
                [1, 2],
                &[1, 2],
                KeyType::ECDSA_SECP256K1,
                PlatformVersion::latest()
            ),
            Destination::Unsupported
        );
    }

    #[test]
    fn should_leave_the_fee_untouched_for_a_withdrawal_that_names_an_output_script() {
        let drive = setup_drive_with_initial_state_structure(None);
        let mut fee = FeeResult::new_from_processing_fee(77);
        let transition =
            IdentityCreditWithdrawalTransition::V1(IdentityCreditWithdrawalTransitionV1 {
                output_script: Some(CoreScript::new_p2sh(hash(1))),
                ..Default::default()
            });
        let result = IdentityCreditWithdrawalTransitionAction::try_from_identity_credit_withdrawal(
            &drive,
            None,
            &transition,
            &BlockInfo::default(),
            &mut fee,
            PlatformVersion::latest(),
        )
        .unwrap();
        assert!(result.is_valid());
        assert_eq!(fee, FeeResult::new_from_processing_fee(77));
    }

    #[test]
    fn should_accumulate_transfer_key_read_fee_into_pre_seeded_fee_result() {
        let drive = setup_drive_with_initial_state_structure(None);
        let platform_version = PlatformVersion::latest();
        let mut identity = Identity::random_identity(1, Some(64), platform_version).unwrap();
        identity.add_public_keys([IdentityPublicKeyV0 {
            id: 1,
            key_type: KeyType::BIP13_SCRIPT_HASH,
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            read_only: true,
            contract_bounds: None,
            data: hash(1).to_vec().into(),
            disabled_at: None,
        }
        .into()]);
        let identity_id = identity.id();
        let block = BlockInfo::default();
        drive
            .add_new_identity(identity, true, &block, true, None, platform_version)
            .unwrap();
        let transition =
            IdentityCreditWithdrawalTransition::V1(IdentityCreditWithdrawalTransitionV1 {
                identity_id,
                nonce: 1,
                amount: 0,
                core_fee_per_byte: 0,
                pooling: Default::default(),
                output_script: None,
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: Default::default(),
            });

        let mut unseeded = FeeResult::default();
        let result = IdentityCreditWithdrawalTransitionAction::try_from_identity_credit_withdrawal(
            &drive,
            None,
            &transition,
            &block,
            &mut unseeded,
            platform_version,
        )
        .unwrap();
        assert!(result.is_valid());
        assert!(unseeded.processing_fee > 0);

        let mut seeded = FeeResult::new_from_processing_fee(77);
        let result = IdentityCreditWithdrawalTransitionAction::try_from_identity_credit_withdrawal(
            &drive,
            None,
            &transition,
            &block,
            &mut seeded,
            platform_version,
        )
        .unwrap();
        assert!(result.is_valid());
        let mut expected = FeeResult::new_from_processing_fee(77);
        expected.checked_add_assign(unseeded).unwrap();
        assert_eq!(seeded, expected);
    }

    #[test]
    fn test_try_from_identity_credit_withdrawal_without_address_and_multiple_transfer_keys() {
        let drive = setup_drive_with_initial_state_structure(None);

        let platform_version = PlatformVersion::latest();

        let mut identity = Identity::random_identity(1, Some(64), platform_version)
            .expect("create random identity");

        let (transfer_key1, _) =
            IdentityPublicKey::random_masternode_transfer_key(2, Some(64), platform_version)
                .expect("create random masternode transfer key");
        let (transfer_key2, _) =
            IdentityPublicKey::random_masternode_transfer_key(3, Some(64), platform_version)
                .expect("create random masternode transfer key");

        identity.add_public_keys([transfer_key1, transfer_key2]);

        let identity_id = identity.id();

        drive
            .add_new_identity(
                identity,
                true,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("create new identity");

        let transition =
            IdentityCreditWithdrawalTransition::V1(IdentityCreditWithdrawalTransitionV1 {
                identity_id,
                nonce: 0,
                amount: 0,
                core_fee_per_byte: 0,
                pooling: Default::default(),
                output_script: None,
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: Default::default(),
            });

        IdentityCreditWithdrawalTransitionAction::try_from_identity_credit_withdrawal(
            &drive,
            None,
            &transition,
            &BlockInfo::default(),
            &mut FeeResult::default(),
            platform_version,
        )
        .expect("create action");
    }
}
