use super::paths::{enrollment_query, policies_path};
use crate::drive::Drive;
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use dpp::dashcore::{PubkeyHash, ScriptBuf};
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use dpp::withdrawal::payout_policy::{PayoutPolicy, PayoutPolicyEntry};
use grovedb::Element;

#[test]
fn should_authenticate_policy_membership_and_non_membership_after_transaction_commit() {
    let drive = setup_drive_with_initial_state_structure(None);
    let version = PlatformVersion::latest();
    let id = Identifier::new([7; 32]);
    let absent = drive.prove_masternode_payout_policy(&id, version).unwrap();
    assert_eq!(
        Drive::verify_masternode_payout_policy(&id, &absent, version)
            .unwrap()
            .1,
        None
    );

    let policy = PayoutPolicy::new(vec![PayoutPolicyEntry {
        script: ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([3; 20])),
        share_bps: 10_000,
    }])
    .unwrap();
    let tx = drive.grove.start_transaction();
    drive
        .store_masternode_payout_policy(&id, &policy, &tx, version)
        .unwrap();
    assert_eq!(
        drive
            .fetch_masternode_payout_policy(&id, Some(&tx), version)
            .unwrap(),
        Some(policy.clone())
    );
    assert_eq!(
        drive
            .fetch_masternode_payout_policy(&id, None, version)
            .unwrap(),
        None
    );
    drive.grove.commit_transaction(tx).unwrap().unwrap();
    let present = drive.prove_masternode_payout_policy(&id, version).unwrap();
    let (root, proved) = Drive::verify_masternode_payout_policy(&id, &present, version).unwrap();
    assert_eq!(proved, Some(policy));
    assert_eq!(
        root,
        drive
            .grove
            .root_hash(None, &version.drive.grove_version)
            .unwrap()
            .unwrap()
    );
    assert!(
        Drive::verify_masternode_payout_policy(&id, &present[..present.len() / 2], version)
            .is_err()
    );
    assert!(
        Drive::verify_masternode_payout_policy(&Identifier::new([8; 32]), &present, version)
            .is_err()
    );
}

#[test]
fn should_report_missing_payout_policy_inside_enrollment_as_integrity_error() {
    let drive = setup_drive_with_initial_state_structure(None);
    let version = PlatformVersion::latest();
    let owner = Identifier::new([11; 32]);
    drive
        .grove_insert_if_not_exists(
            policies_path().as_slice().into(),
            owner.as_slice(),
            Element::empty_tree(),
            None,
            None,
            &version.drive,
        )
        .unwrap();
    assert!(drive
        .fetch_masternode_payout_policy(&owner, None, version)
        .is_err());
    assert!(drive
        .prove_masternode_payout_policy(&owner, version)
        .is_err());
    let proof = drive
        .grove_get_proved_path_query(&enrollment_query(&owner), None, &mut vec![], &version.drive)
        .unwrap();
    assert!(Drive::verify_masternode_payout_policy(&owner, &proof, version).is_err());
}

#[test]
fn should_bind_registered_withdrawal_execution_after_queue_status_has_advanced() {
    use super::withdrawal::registered_withdrawal_document_id;
    use crate::util::object_size_info::{DocumentAndContractInfo, DocumentInfo, OwnedDocumentInfo};
    use dpp::block::block_info::BlockInfo;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contracts::withdrawals_contract::v3::document_types::withdrawal::{
        properties, NAME, REGISTERED_PAYOUT_KIND,
    };
    use dpp::data_contracts::{withdrawals_contract::WithdrawalStatus, SystemDataContract};
    use dpp::document::{Document, DocumentV0};
    use dpp::state_transition::{
        identity_credit_withdrawal_transition::v2::IdentityCreditWithdrawalTransitionV2,
        StateTransition,
    };
    use dpp::system_data_contracts::load_system_data_contract;
    use dpp::withdrawal::payout_policy::encode_outputs;

    let drive = setup_drive_with_initial_state_structure(None);
    let version = PlatformVersion::latest();
    let block = BlockInfo::default_with_time(100);
    let contract = load_system_data_contract(SystemDataContract::Withdrawals, version).unwrap();
    let document_type = contract.document_type_for_name(NAME).unwrap();
    drive
        .apply_contract(&contract, block, true, None, None, version)
        .unwrap();
    let owner = Identifier::new([13; 32]);
    let script = ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([17; 20]));
    let policy = PayoutPolicy::new(vec![PayoutPolicyEntry {
        script: script.clone(),
        share_bps: 10_000,
    }])
    .unwrap();
    let amount = policy.minimum_gross_credits(1, version).unwrap();
    let payment = policy.calculate_withdrawal(amount, 1, version).unwrap();
    let transition = IdentityCreditWithdrawalTransitionV2 {
        identity_id: owner,
        nonce: 4,
        amount,
        policy_commitment: policy.commitment(&owner),
        core_fee_per_byte: 1,
        ..Default::default()
    };
    let document: Document = DocumentV0 {
        id: registered_withdrawal_document_id(&transition),
        owner_id: owner,
        revision: Some(3),
        contract_version: Some(3),
        created_at: Some(50),
        updated_at: Some(block.time_ms),
        properties: [
            (properties::AMOUNT.to_string(), amount.into()),
            (properties::CORE_FEE_PER_BYTE.to_string(), 1u32.into()),
            (properties::POOLING.to_string(), 0u8.into()),
            (
                properties::OUTPUT_SCRIPT.to_string(),
                script.into_bytes().into(),
            ),
            (
                properties::STATUS.to_string(),
                (WithdrawalStatus::COMPLETE as u8).into(),
            ),
            (properties::KIND.to_string(), REGISTERED_PAYOUT_KIND.into()),
            (
                properties::POLICY_COMMITMENT.to_string(),
                transition.policy_commitment.into(),
            ),
            (
                properties::CORE_FEE.to_string(),
                payment.core_fee_duffs.into(),
            ),
            (
                properties::OUTPUTS.to_string(),
                encode_outputs(&payment.outputs, 1_000).unwrap().into(),
            ),
        ]
        .into(),
        ..Default::default()
    }
    .into();
    drive
        .add_document_for_contract(
            DocumentAndContractInfo {
                owned_document_info: OwnedDocumentInfo {
                    document_info: DocumentInfo::DocumentRefInfo((&document, None)),
                    owner_id: None,
                },
                contract: &contract,
                document_type,
            },
            false,
            block,
            true,
            None,
            version,
        )
        .unwrap();
    let request: StateTransition = transition.clone().into();
    let proof = drive
        .prove_state_transition(&request, None, version)
        .unwrap()
        .into_data()
        .unwrap();
    let (_, verified) = Drive::verify_state_transition_was_executed_with_proof(
        &request,
        &block,
        &proof,
        &|_| Ok(None),
        version,
    )
    .unwrap();
    assert!(verified.is_execution_proved());
    let wrong_amount = IdentityCreditWithdrawalTransitionV2 {
        amount: amount + 1_000,
        ..transition.clone()
    }
    .into();
    assert!(Drive::verify_state_transition_was_executed_with_proof(
        &wrong_amount,
        &block,
        &proof,
        &|_| Ok(None),
        version,
    )
    .is_err());
    let wrong_rate = IdentityCreditWithdrawalTransitionV2 {
        core_fee_per_byte: 2,
        ..transition
    }
    .into();
    assert!(Drive::verify_state_transition_was_executed_with_proof(
        &wrong_rate,
        &block,
        &proof,
        &|_| Ok(None),
        version,
    )
    .is_err());
}
