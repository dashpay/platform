use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use dashcore::Network;
use platform_version::version::PlatformVersion;

/// A node's stateless structure rules for a transition. They read the transition, the network and
/// the version tables alone, so a client gets the node's verdict for this stage. The node may
/// refuse the transition on other grounds before it reaches them.
pub trait StateTransitionBaseStructureValidation {
    /// Returns the consensus verdict, or a protocol error if the rules cannot be selected or run.
    fn validate_base_structure(
        &self,
        network: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError>;
}

#[cfg(test)]
mod validate_base_structure {
    use super::*;
    use crate::consensus::basic::BasicError;
    use crate::consensus::codes::ErrorWithCode;
    use crate::consensus::ConsensusError;
    use crate::data_contract::config::moderation::ContractModerationReason;
    use crate::identity::core_script::CoreScript;
    use crate::identity::state_transition::asset_lock_proof::AssetLockProof;
    use crate::identity::{KeyType, Purpose, SecurityLevel};
    use crate::prelude::Identifier;
    use crate::state_transition::contract_fee_claim_transition::v0::ContractFeeClaimTransitionV0;
    use crate::state_transition::contract_fee_claim_transition::{
        ContractFeeClaimTransition, ContractFeePot,
    };
    use crate::state_transition::contract_user_moderation_transition::v0::ContractUserModerationTransitionV0;
    use crate::state_transition::contract_user_moderation_transition::{
        ContractUserModerationAction as Action, ContractUserModerationTransition,
    };
    use crate::state_transition::identity_create_transition::v0::IdentityCreateTransitionV0;
    use crate::state_transition::identity_create_transition::IdentityCreateTransition;
    use crate::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
    use crate::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
    use crate::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
    use crate::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
    use crate::state_transition::identity_key_limits_update_transition::v0::IdentityKeyLimitsUpdateTransitionV0;
    use crate::state_transition::identity_key_limits_update_transition::IdentityKeyLimitsUpdateTransition;
    use crate::state_transition::identity_topup_transition::v0::IdentityTopUpTransitionV0;
    use crate::state_transition::identity_topup_transition::IdentityTopUpTransition;
    use crate::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
    use crate::state_transition::identity_update_transition::IdentityUpdateTransition;
    use crate::state_transition::public_key_in_creation::v1::IdentityPublicKeyInCreationV1;
    use crate::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
    use crate::tests::fixtures::raw_instant_asset_lock_proof_fixture;
    use crate::withdrawal::Pooling;
    use dashcore::transaction::special_transaction::TransactionPayload;
    use dashcore::{ScriptBuf, TxIn, Txid};
    use platform_value::Value;

    fn check(
        transition: impl StateTransitionBaseStructureValidation,
        expected: &[u32],
        platform_version: &PlatformVersion,
    ) {
        let result = transition
            .validate_base_structure(Network::Regtest, platform_version)
            .unwrap();
        assert_eq!(
            result
                .errors
                .iter()
                .map(ErrorWithCode::code)
                .collect::<Vec<_>>(),
            expected,
            "{result:?}"
        );
    }

    #[test]
    fn should_check_recipient_before_transfer_amount() {
        let transfer = |recipient_id, amount| {
            IdentityCreditTransferTransition::V0(IdentityCreditTransferTransitionV0 {
                recipient_id,
                amount,
                ..Default::default()
            })
        };
        let other = Identifier::new([1; 32]);
        let version = PlatformVersion::latest();
        check(transfer(other, 100_000), &[], version);
        check(transfer(other, 99_999), &[10524], version);
        check(transfer(Default::default(), 0), &[10528], version);
    }

    #[test]
    fn should_check_the_proof_first_for_creation_and_top_up() {
        let proof = raw_instant_asset_lock_proof_fixture(None, None);
        let identity_id = AssetLockProof::Instant(proof.clone())
            .create_identifier()
            .unwrap();
        let verify = |proof, expected: &[u32]| {
            let asset_lock_proof = AssetLockProof::Instant(proof);
            for version in [PlatformVersion::get(14).unwrap(), PlatformVersion::latest()] {
                check(
                    IdentityTopUpTransition::V0(IdentityTopUpTransitionV0 {
                        asset_lock_proof: asset_lock_proof.clone(),
                        ..Default::default()
                    }),
                    expected,
                    version,
                );
                check(
                    IdentityCreateTransition::V0(IdentityCreateTransitionV0 {
                        asset_lock_proof: asset_lock_proof.clone(),
                        identity_id,
                        ..Default::default()
                    }),
                    expected,
                    version,
                );
            }
        };
        verify(proof.clone(), &[]);
        let mut invalid = proof.clone();
        invalid.instant_lock.txid = Txid::all_zeros();
        verify(invalid, &[10502]);
        let mut invalid = proof.clone();
        invalid.output_index = 1;
        verify(invalid, &[10505]);
        let mut invalid = proof.clone();
        invalid.transaction.special_transaction_payload = None;
        invalid.instant_lock.txid = invalid.transaction.txid();
        verify(invalid, &[10509]);
        let mut invalid = proof.clone();
        let Some(TransactionPayload::AssetLockPayloadType(payload)) =
            invalid.transaction.special_transaction_payload.as_mut()
        else {
            panic!("expected an asset lock")
        };
        payload.credit_outputs[0].script_pubkey = ScriptBuf::new();
        invalid.instant_lock.txid = invalid.transaction.txid();
        verify(invalid, &[10510]);

        let mut oversized = proof;
        oversized.transaction.input = vec![TxIn::default(); 101];
        oversized.instant_lock.txid = oversized.transaction.txid();
        let asset_lock_proof = AssetLockProof::Instant(oversized);
        check(
            IdentityTopUpTransition::V0(IdentityTopUpTransitionV0 {
                asset_lock_proof: asset_lock_proof.clone(),
                ..Default::default()
            }),
            &[10534],
            PlatformVersion::latest(),
        );
        check(
            IdentityCreateTransition::V0(IdentityCreateTransitionV0 {
                asset_lock_proof,
                ..Default::default()
            }),
            &[10534],
            PlatformVersion::latest(),
        );
    }

    #[test]
    fn should_check_creation_key_count_before_the_identifier_from_protocol_15() {
        let create = |count| {
            IdentityCreateTransition::V0(IdentityCreateTransitionV0 {
                asset_lock_proof: AssetLockProof::Instant(raw_instant_asset_lock_proof_fixture(
                    None, None,
                )),
                public_keys: vec![IdentityPublicKeyInCreation::V0(Default::default()); count],
                ..Default::default()
            })
        };
        for version in [PlatformVersion::get(14).unwrap(), PlatformVersion::latest()] {
            check(create(7), &[40205], version);
        }
        check(create(0), &[], PlatformVersion::get(14).unwrap());
        check(create(0), &[10102], PlatformVersion::latest());
    }

    #[test]
    fn should_check_disabled_and_added_keys_in_an_update() {
        let update = |disable_public_keys, add_public_keys, expected: &[u32]| {
            check(
                IdentityUpdateTransition::V0(IdentityUpdateTransitionV0 {
                    disable_public_keys,
                    add_public_keys,
                    ..Default::default()
                }),
                expected,
                PlatformVersion::latest(),
            )
        };
        update(vec![1], vec![], &[]);
        update(vec![], vec![], &[10526]);
        update((0..11).collect(), vec![], &[40205]);
        update(vec![1, 1], vec![], &[10501]);
        let key = IdentityPublicKeyInCreationV1 {
            key_type: KeyType::ECDSA_SECP256K1,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            ..Default::default()
        };
        let added = IdentityPublicKeyInCreation::V1(key.clone());
        update(vec![0], vec![added.clone()], &[10516]);
        update(vec![], vec![added.clone(); 2], &[10501]);
        update(
            vec![],
            vec![
                added,
                IdentityPublicKeyInCreation::V1(IdentityPublicKeyInCreationV1 {
                    id: 1,
                    ..key.clone()
                }),
            ],
            &[10500],
        );
        let refuse =
            |key, code| update(vec![], vec![IdentityPublicKeyInCreation::V1(key)], &[code]);
        refuse(
            IdentityPublicKeyInCreationV1 {
                purpose: Purpose::ENCRYPTION,
                ..key.clone()
            },
            10519,
        );
        refuse(
            IdentityPublicKeyInCreationV1 {
                security_level: SecurityLevel::MASTER,
                expires_at: Some(1),
                ..key.clone()
            },
            10536,
        );
        refuse(
            IdentityPublicKeyInCreationV1 {
                total_budget: Some(0),
                ..key.clone()
            },
            10537,
        );
        refuse(
            IdentityPublicKeyInCreationV1 {
                key_type: KeyType::ML_KEM_768,
                ..key.clone()
            },
            10540,
        );
        refuse(
            IdentityPublicKeyInCreationV1 {
                key_type: KeyType::ML_DSA_65,
                ..key.clone()
            },
            10511,
        );
        refuse(key.clone(), 10541);
        refuse(
            IdentityPublicKeyInCreationV1 {
                expires_at: Some(1),
                ..key
            },
            10542,
        );
    }

    #[test]
    fn should_apply_the_selected_withdrawal_rules() {
        let valid = IdentityCreditWithdrawalTransitionV1 {
            amount: 3_000_000,
            core_fee_per_byte: 1,
            ..Default::default()
        };
        let withdrawal = IdentityCreditWithdrawalTransition::V1;
        check(
            withdrawal(valid.clone()),
            &[10006],
            PlatformVersion::get(3).unwrap(),
        );
        for version in [PlatformVersion::get(13).unwrap(), PlatformVersion::latest()] {
            check(withdrawal(valid.clone()), &[], version);
            check(
                withdrawal(IdentityCreditWithdrawalTransitionV1 {
                    amount: 1,
                    ..valid.clone()
                }),
                &[10525],
                version,
            );
            check(
                withdrawal(IdentityCreditWithdrawalTransitionV1 {
                    pooling: Pooling::IfAvailable,
                    ..valid.clone()
                }),
                &[10523],
                version,
            );
            check(
                withdrawal(IdentityCreditWithdrawalTransitionV1 {
                    core_fee_per_byte: 4,
                    ..valid.clone()
                }),
                &[10522],
                version,
            );
            check(
                withdrawal(IdentityCreditWithdrawalTransitionV1 {
                    output_script: Some(CoreScript::new(ScriptBuf::new())),
                    ..valid.clone()
                }),
                &[10521],
                version,
            );
        }
        check(
            withdrawal(IdentityCreditWithdrawalTransitionV1 {
                core_fee_per_byte: 10_946,
                ..valid.clone()
            }),
            &[10522],
            PlatformVersion::latest(),
        );
        let below_floor = withdrawal(IdentityCreditWithdrawalTransitionV1 {
            amount: 1_000_000,
            ..valid
        });
        let result = below_floor
            .validate_base_structure(Network::Testnet, PlatformVersion::get(15).unwrap())
            .unwrap();
        assert!(
            matches!(result.errors.as_slice(), [ConsensusError::BasicError(BasicError::InvalidIdentityCreditWithdrawalTransitionAmountError(error))] if error.min_amount() == 1_190_000 && error.max_amount() == 50_000_000_000_000)
        );
    }

    #[test]
    fn should_allow_a_thousand_dash_withdrawal_from_protocol_16() {
        let withdrawal =
            IdentityCreditWithdrawalTransition::V1(IdentityCreditWithdrawalTransitionV1 {
                amount: 100_000_000_000_000,
                core_fee_per_byte: 1,
                ..Default::default()
            });
        check(
            withdrawal.clone(),
            &[10525],
            PlatformVersion::get(15).unwrap(),
        );
        check(withdrawal, &[], PlatformVersion::latest());
    }

    #[test]
    fn should_require_a_change_and_a_positive_key_budget() {
        let update = |total_budget| {
            IdentityKeyLimitsUpdateTransition::V0(IdentityKeyLimitsUpdateTransitionV0 {
                total_budget,
                ..Default::default()
            })
        };
        check(update(Some(1)), &[], PlatformVersion::latest());
        check(update(None), &[10539], PlatformVersion::latest());
        check(update(Some(0)), &[10537], PlatformVersion::latest());
    }

    #[test]
    fn should_check_moderation_target_time_reason_and_fields() {
        let moderate = |action, expected: &[u32]| {
            check(
                ContractUserModerationTransition::V0(ContractUserModerationTransitionV0 {
                    action,
                    ..Default::default()
                }),
                expected,
                PlatformVersion::latest(),
            )
        };
        let identity_id = Identifier::new([1; 32]);
        moderate(Action::Unban { identity_id }, &[]);
        moderate(
            Action::Unban {
                identity_id: Default::default(),
            },
            &[10901],
        );
        moderate(
            Action::Suspend {
                identity_id,
                until: u64::MAX,
                reason: Default::default(),
            },
            &[10700],
        );
        moderate(
            Action::Warn {
                identity_id,
                reason: ContractModerationReason::from_text("x".repeat(1025)),
            },
            &[10903],
        );
        moderate(
            Action::Warn {
                identity_id,
                reason: ContractModerationReason::default()
                    .with_documents(vec![Default::default()]),
            },
            &[10904],
        );
        for fields in [
            Default::default(),
            [("$id".to_string(), Value::Null)].into(),
        ] {
            moderate(
                Action::ChangeDocumentFields {
                    document_type_name: "post".into(),
                    document_id: identity_id,
                    fields,
                    reason: Default::default(),
                },
                &[10905],
            );
        }
    }

    #[test]
    fn should_accept_either_fee_pot() {
        for pot in [ContractFeePot::Owner, ContractFeePot::Moderators] {
            check(
                ContractFeeClaimTransition::V0(ContractFeeClaimTransitionV0 {
                    pot,
                    ..Default::default()
                }),
                &[],
                PlatformVersion::latest(),
            );
        }
    }

    #[test]
    fn should_report_an_inactive_kind_as_unsupported() {
        let version = PlatformVersion::get(13).unwrap();
        let check = |transition: &dyn StateTransitionBaseStructureValidation| {
            assert!(matches!(
                transition.validate_base_structure(Network::Regtest, version),
                Err(ProtocolError::NotSupported(_))
            ));
        };
        check(&ContractFeeClaimTransition::V0(Default::default()));
        check(&ContractUserModerationTransition::V0(Default::default()));
        check(&IdentityKeyLimitsUpdateTransition::V0(Default::default()));
    }
}
