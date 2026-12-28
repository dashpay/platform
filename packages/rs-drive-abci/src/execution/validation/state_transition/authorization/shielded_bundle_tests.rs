//! The execution input holds no witness of a shielded bundle a transition carries of its own,
//! only its shape; the witness put back is the one taken out; and a bundle witness authorizes
//! only the transition it is the witness of.

use super::shielded_bundle::{put_back_shielded_witness, take_out_shielded_bundle_witnesses};
use super::tests::WitnessOmitted;
use crate::execution::validation::state_transition::authorization::{
    ExecutionInput, ShieldedBundleAuthorization,
};
use crate::execution::validation::state_transition::processor::shielded_proof::{
    validate_shielded_proof, ShieldedProofToCheck,
};
use crate::execution::validation::state_transition::state_transitions::test_helpers::{
    build_outputs_only_bundle_bound, create_platform_address,
};
use assert_matches::assert_matches;
use dpp::address_funds::{AddressFundsFeeStrategyStep, AddressWitness};
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::identity::core_script::CoreScript;
use dpp::identity::{KeyType, Purpose, SecurityLevel};
use dpp::platform_value::{BinaryData, Identifier};
use dpp::prelude::AssetLockProof;
use dpp::serialization::{PlatformSerializable, Signable};
use dpp::shielded::{shield_from_identity_extra_sighash_data, SerializedAction};
use dpp::state_transition::identity_create_from_shielded_pool_transition::v0::IdentityCreateFromShieldedPoolTransitionV0;
use dpp::state_transition::identity_create_from_shielded_pool_transition::IdentityCreateFromShieldedPoolTransition;
use dpp::state_transition::identity_top_up_from_shielded_pool_transition::v0::IdentityTopUpFromShieldedPoolTransitionV0;
use dpp::state_transition::identity_top_up_from_shielded_pool_transition::IdentityTopUpFromShieldedPoolTransition;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::v0::PrivateDocumentCreateFromShieldedPoolTransitionV0;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::v1::{
    PrivateDocumentCreateFromShieldedPoolTransitionV1, PrivateDocumentEntriesTarget,
};
use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
use dpp::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::shield_from_asset_lock_transition::v0::ShieldFromAssetLockTransitionV0;
use dpp::state_transition::shield_from_asset_lock_transition::v1::ShieldFromAssetLockTransitionV1;
use dpp::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition;
use dpp::state_transition::shield_from_identity_transition::v0::ShieldFromIdentityTransitionV0;
use dpp::state_transition::shield_from_identity_transition::ShieldFromIdentityTransition;
use dpp::state_transition::shield_transition::v0::ShieldTransitionV0;
use dpp::state_transition::shield_transition::ShieldTransition;
use dpp::state_transition::shielded_transfer_transition::v0::ShieldedTransferTransitionV0;
use dpp::state_transition::shielded_transfer_transition::ShieldedTransferTransition;
use dpp::state_transition::shielded_withdrawal_transition::v0::ShieldedWithdrawalTransitionV0;
use dpp::state_transition::shielded_withdrawal_transition::ShieldedWithdrawalTransition;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::v0::TokenPurchaseFromShieldedPoolTransitionV0;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::TokenPurchaseFromShieldedPoolTransition;
use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::v0::TokenShieldedTransferWithShieldedFeeTransitionV0;
use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::TokenShieldedTransferWithShieldedFeeTransition;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::v0::TokenUnshieldWithShieldedFeeTransitionV0;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::TokenUnshieldWithShieldedFeeTransition;
use dpp::state_transition::unshield_transition::v0::UnshieldTransitionV0;
use dpp::state_transition::unshield_transition::UnshieldTransition;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use dpp::withdrawal::Pooling;
use platform_version::version::mocks::v7_test::TEST_PLATFORM_V7;
use platform_version::version::mocks::v9_test::TEST_PLATFORM_V9;
use std::collections::BTreeMap;

/// An action whose every field is `seed`-derived and not zero, its spend authorization signature
/// included
fn action(seed: u8) -> SerializedAction {
    SerializedAction {
        nullifier: [seed; 32],
        rk: [seed.wrapping_add(1); 32],
        cmx: [seed.wrapping_add(2); 32],
        encrypted_note: vec![seed.wrapping_add(3); 216],
        cv_net: [seed.wrapping_add(4); 32],
        spend_auth_sig: [seed.wrapping_add(5); 64],
    }
}

fn actions(seed: u8, count: u8) -> Vec<SerializedAction> {
    (0..count).map(|index| action(seed + 10 * index)).collect()
}

fn key_with_proof_of_possession() -> IdentityPublicKeyInCreation {
    IdentityPublicKeyInCreation::V0(IdentityPublicKeyInCreationV0 {
        id: 0,
        key_type: KeyType::ML_DSA_65_ECDSA_P384,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::MASTER,
        contract_bounds: None,
        read_only: false,
        data: BinaryData::new(vec![1; 2001]),
        signature: BinaryData::new(vec![7; 3405]),
    })
}

/// One transition of each kind and version that carries a shielded bundle of its own, every
/// bundle with a proof, a binding signature and spend authorization signatures that are not
/// zero.
pub(super) fn transitions_with_a_bundle() -> Vec<StateTransition> {
    let mut inputs = BTreeMap::new();
    inputs.insert(create_platform_address(1), (1, 1_000));
    vec![
        ShieldTransition::V0(ShieldTransitionV0 {
            inputs,
            actions: actions(10, 2),
            amount: 900,
            anchor: [2; 32],
            proof: vec![3; 40],
            binding_signature: [4; 64],
            fee_strategy: vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            user_fee_increase: 0,
            input_witnesses: vec![AddressWitness::P2pkh {
                signature: BinaryData::new(vec![9; 65]),
            }],
        })
        .into(),
        ShieldedTransferTransition::V0(ShieldedTransferTransitionV0 {
            actions: actions(20, 2),
            value_balance: 5,
            anchor: [2; 32],
            proof: vec![3; 41],
            binding_signature: [4; 64],
        })
        .into(),
        UnshieldTransition::V0(UnshieldTransitionV0 {
            output_address: create_platform_address(2),
            actions: actions(30, 3),
            unshielding_amount: 5,
            anchor: [2; 32],
            proof: vec![3; 42],
            binding_signature: [4; 64],
        })
        .into(),
        ShieldFromAssetLockTransition::V0(ShieldFromAssetLockTransitionV0 {
            asset_lock_proof: AssetLockProof::default(),
            actions: actions(40, 2),
            value_balance: 5,
            anchor: [2; 32],
            proof: vec![3; 43],
            binding_signature: [4; 64],
            surplus_output: None,
            signature: BinaryData::new(vec![8; 65]),
        })
        .into(),
        ShieldFromAssetLockTransition::V1(ShieldFromAssetLockTransitionV1 {
            asset_lock_proof: AssetLockProof::default(),
            actions: actions(45, 2),
            value_balance: 5,
            anchor: [2; 32],
            proof: vec![3; 44],
            binding_signature: [4; 64],
            surplus_output: Some(create_platform_address(3)),
            signature: BinaryData::new(vec![8; 65]),
        })
        .into(),
        ShieldedWithdrawalTransition::V0(ShieldedWithdrawalTransitionV0 {
            actions: actions(50, 2),
            unshielding_amount: 5,
            anchor: [2; 32],
            proof: vec![3; 45],
            binding_signature: [4; 64],
            core_fee_per_byte: 1,
            pooling: Pooling::Never,
            output_script: CoreScript::new_p2pkh([6; 20]),
        })
        .into(),
        IdentityCreateFromShieldedPoolTransition::V0(IdentityCreateFromShieldedPoolTransitionV0 {
            public_keys: vec![key_with_proof_of_possession()],
            denomination: 5,
            actions: actions(60, 2),
            anchor: [2; 32],
            proof: vec![3; 46],
            binding_signature: [4; 64],
            send_to_address_on_creation_failure: create_platform_address(4),
            identity_id: Identifier::from([5; 32]),
        })
        .into(),
        ShieldFromIdentityTransition::V0(ShieldFromIdentityTransitionV0 {
            identity_id: Identifier::from([1; 32]),
            amount: 5,
            actions: actions(70, 2),
            anchor: [2; 32],
            proof: vec![3; 47],
            binding_signature: [4; 64],
            nonce: 1,
            user_fee_increase: 0,
            signature_public_key_id: 1,
            signature: BinaryData::new(vec![8; 65]),
        })
        .into(),
        IdentityTopUpFromShieldedPoolTransition::V0(IdentityTopUpFromShieldedPoolTransitionV0 {
            identity_id: Identifier::from([1; 32]),
            actions: actions(80, 2),
            top_up_amount: 5,
            anchor: [2; 32],
            proof: vec![3; 48],
            binding_signature: [4; 64],
        })
        .into(),
        TokenShieldedTransferWithShieldedFeeTransition::V0(
            TokenShieldedTransferWithShieldedFeeTransitionV0 {
                data_contract_id: Identifier::from([1; 32]),
                token_contract_position: 0,
                token_id: Identifier::from([2; 32]),
                token_actions: actions(90, 2),
                token_anchor: [2; 32],
                token_proof: vec![3; 49],
                token_binding_signature: [4; 64],
                fee_actions: actions(95, 3),
                fee_anchor: [5; 32],
                fee_proof: vec![6; 50],
                fee_binding_signature: [7; 64],
                credit_amount: 5,
            },
        )
        .into(),
        TokenUnshieldWithShieldedFeeTransition::V0(TokenUnshieldWithShieldedFeeTransitionV0 {
            data_contract_id: Identifier::from([1; 32]),
            token_contract_position: 0,
            token_id: Identifier::from([2; 32]),
            recipient_id: Identifier::from([3; 32]),
            amount: 5,
            token_actions: actions(100, 2),
            token_anchor: [2; 32],
            token_proof: vec![3; 51],
            token_binding_signature: [4; 64],
            fee_actions: actions(105, 2),
            fee_anchor: [5; 32],
            fee_proof: vec![6; 52],
            fee_binding_signature: [7; 64],
            credit_amount: 5,
        })
        .into(),
        TokenPurchaseFromShieldedPoolTransition::V0(TokenPurchaseFromShieldedPoolTransitionV0 {
            data_contract_id: Identifier::from([1; 32]),
            token_contract_position: 0,
            token_id: Identifier::from([2; 32]),
            token_count: 5,
            total_agreed_price: 6,
            token_actions: actions(110, 2),
            token_anchor: [2; 32],
            token_proof: vec![3; 53],
            token_binding_signature: [4; 64],
            fee_actions: actions(115, 2),
            fee_anchor: [5; 32],
            fee_proof: vec![6; 54],
            fee_binding_signature: [7; 64],
            credit_amount: 5,
        })
        .into(),
        PrivateDocumentCreateFromShieldedPoolTransition::V0(
            PrivateDocumentCreateFromShieldedPoolTransitionV0 {
                data_contract_id: Identifier::from([1; 32]),
                document_type_name: "note".to_string(),
                entries: vec![BinaryData::new(vec![1; 10])],
                actions: actions(120, 2),
                value_balance: 5,
                anchor: [2; 32],
                proof: vec![3; 55],
                binding_signature: [4; 64],
            },
        )
        .into(),
        PrivateDocumentCreateFromShieldedPoolTransition::V1(
            PrivateDocumentCreateFromShieldedPoolTransitionV1 {
                targets: vec![PrivateDocumentEntriesTarget {
                    data_contract_id: Identifier::from([1; 32]),
                    document_type_name: "note".to_string(),
                    bucket: 1,
                    entries: vec![BinaryData::new(vec![1; 10])],
                }],
                actions: actions(130, 2),
                value_balance: 5,
                anchor: [2; 32],
                proof: vec![3; 56],
                binding_signature: [4; 64],
            },
        )
        .into(),
    ]
}

/// The execution input of each of the twelve kinds that carry a shielded bundle of their own
/// holds every action, anchor and amount of each bundle but no byte of its proof, its binding
/// signature or its spend authorization signatures, which keep their shape: a proof of zeros as
/// long as the proof, so the structure rule refusing an empty proof and the length of the
/// signable bytes read the same. An identity create from the shielded pool loses the proofs of
/// possession of its keys too. Putting the witness back gives the transition again.
#[test]
fn should_take_out_the_witness_of_every_shielded_bundle_and_keep_its_shape() {
    let platform_version = PlatformVersion::latest();
    let transitions = transitions_with_a_bundle();
    let kinds = transitions
        .iter()
        .map(|transition| transition.name())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(kinds.len(), 12);
    for transition in transitions {
        let name = transition.name();
        let input = ExecutionInput::from_legacy_form(&transition, 0, platform_version)
            .expect("expected the execution input");
        let executed = input.state_transition();

        let mut expected = transition.clone();
        let witnesses = take_out_shielded_bundle_witnesses(&mut expected);
        assert!(!witnesses.is_empty(), "{name}");
        assert!(
            witnesses.iter().all(|witness| !witness.holds_only_zeros()),
            "{name}"
        );
        if expected.signature().is_some() {
            expected.set_signature(BinaryData::default());
        }
        if let StateTransition::Shield(ShieldTransition::V0(shield)) = &mut expected {
            let StateTransition::Shield(ShieldTransition::V0(executed_shield)) = executed else {
                panic!("expected a shield");
            };
            shield.input_witnesses = executed_shield.input_witnesses.clone();
        }
        if let StateTransition::IdentityCreateFromShieldedPool(
            IdentityCreateFromShieldedPoolTransition::V0(creation),
        ) = &mut expected
        {
            creation.public_keys[0] =
                IdentityPublicKeyInCreation::V0(IdentityPublicKeyInCreationV0 {
                    signature: BinaryData::default(),
                    ..match key_with_proof_of_possession() {
                        IdentityPublicKeyInCreation::V0(key) => key,
                        IdentityPublicKeyInCreation::V1(_) => unreachable!("a version 0 key"),
                    }
                });
        }
        assert_eq!(executed, &expected, "{name}");

        // No witness byte is left: every proof is zeros and every signature is zero
        let mut reduced_again = executed.clone();
        let shapes = take_out_shielded_bundle_witnesses(&mut reduced_again);
        assert_eq!(&reduced_again, executed, "{name}");
        assert_eq!(shapes.len(), witnesses.len(), "{name}");
        assert!(
            shapes.iter().all(|shape| shape.holds_only_zeros()),
            "{name}"
        );

        assert_eq!(
            executed
                .signable_bytes()
                .expect("expected signable bytes")
                .len(),
            transition
                .signable_bytes()
                .expect("expected signable bytes")
                .len(),
            "{name}"
        );

        let mut witnessed = executed.clone();
        assert!(put_back_shielded_witness(&transition, &mut witnessed));
        if let Some(signature) = transition.signature() {
            witnessed.set_signature(signature.clone());
        }
        if let StateTransition::Shield(ShieldTransition::V0(shield)) = &mut witnessed {
            let StateTransition::Shield(ShieldTransition::V0(original)) = &transition else {
                panic!("expected a shield");
            };
            shield.input_witnesses = original.input_witnesses.clone();
        }
        assert_eq!(witnessed, transition, "{name}");
    }
}

/// A bundle witness of another shape than the bundles of the transition execution reads (another
/// number of actions, a proof of another length, another number of keys with proofs of
/// possession) cannot be put back, and the authorization step refuses it without verifying it.
#[test]
fn should_refuse_a_bundle_witness_of_another_shape() {
    let platform_version = PlatformVersion::latest();
    let transfer = |action_count: u8, proof_length: usize| -> StateTransition {
        ShieldedTransferTransition::V0(ShieldedTransferTransitionV0 {
            actions: actions(20, action_count),
            value_balance: 5,
            anchor: [2; 32],
            proof: vec![3; proof_length],
            binding_signature: [4; 64],
        })
        .into()
    };
    let executed = ExecutionInput::from_legacy_form(&transfer(2, 40), 0, platform_version)
        .expect("expected the execution input");
    for other_shape in [transfer(3, 40), transfer(2, 41)] {
        let mut witnessed = executed.state_transition().clone();
        assert!(!put_back_shielded_witness(&other_shape, &mut witnessed));
        assert_eq!(&witnessed, executed.state_transition());
        let result = other_shape
            .authorize_shielded_bundles(executed.state_transition(), platform_version)
            .expect("expected the authorization to run");
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::StateError(
                StateError::InvalidShieldedProofError(_)
            )]
        );
    }

    let creation = transitions_with_a_bundle()
        .into_iter()
        .find(|transition| {
            matches!(
                transition,
                StateTransition::IdentityCreateFromShieldedPool(_)
            )
        })
        .expect("expected an identity create from the shielded pool");
    let mut with_another_key = creation.clone();
    if let StateTransition::IdentityCreateFromShieldedPool(
        IdentityCreateFromShieldedPoolTransition::V0(v0),
    ) = &mut with_another_key
    {
        v0.public_keys.push(key_with_proof_of_possession());
    }
    let executed = ExecutionInput::from_legacy_form(&creation, 0, platform_version)
        .expect("expected the execution input");
    let mut witnessed = executed.state_transition().clone();
    assert!(!put_back_shielded_witness(
        &with_another_key,
        &mut witnessed
    ));
}

/// The witness of an identity create from the shielded pool that adds another number of keys
/// than the transition execution reads is refused before any of it is put back: its bundle has
/// the same shape, and the transition is left byte for byte as it was, not with the bundle's
/// witness in it.
#[test]
fn should_leave_the_transition_unchanged_for_the_witness_of_another_number_of_keys() {
    let platform_version = PlatformVersion::latest();
    let creation = transitions_with_a_bundle()
        .into_iter()
        .find(|transition| {
            matches!(
                transition,
                StateTransition::IdentityCreateFromShieldedPool(_)
            )
        })
        .expect("expected an identity create from the shielded pool");
    let executed = ExecutionInput::from_legacy_form(&creation, 0, platform_version)
        .expect("expected the execution input");
    let executed_bytes = executed
        .state_transition()
        .serialize_to_bytes()
        .expect("expected the transition to serialize");

    let with_keys = |change_keys: fn(&mut Vec<IdentityPublicKeyInCreation>)| {
        let mut other_form = creation.clone();
        let StateTransition::IdentityCreateFromShieldedPool(
            IdentityCreateFromShieldedPoolTransition::V0(v0),
        ) = &mut other_form
        else {
            panic!("expected an identity create from the shielded pool");
        };
        change_keys(&mut v0.public_keys);
        other_form
    };
    let with_another_key = with_keys(|keys| keys.push(key_with_proof_of_possession()));
    let without_its_keys = with_keys(|keys| keys.clear());
    for other_form in [with_another_key, without_its_keys] {
        let mut witnessed = executed.state_transition().clone();
        assert!(!put_back_shielded_witness(&other_form, &mut witnessed));
        assert_eq!(&witnessed, executed.state_transition());
        assert_eq!(
            witnessed
                .serialize_to_bytes()
                .expect("expected the transition to serialize"),
            executed_bytes
        );
    }
}

/// Two shields from identity with valid bundles, one funded by each of two identities.
fn shields_from_two_identities() -> (StateTransition, StateTransition) {
    let platform_version = PlatformVersion::latest();
    let shield_from = |identity: [u8; 32]| -> StateTransition {
        let extra_sighash_data =
            shield_from_identity_extra_sighash_data(&identity, platform_version)
                .expect("expected the sighash data");
        let bundle = build_outputs_only_bundle_bound(10_000, &extra_sighash_data);
        ShieldFromIdentityTransition::V0(ShieldFromIdentityTransitionV0 {
            identity_id: Identifier::from(identity),
            amount: bundle.amount,
            actions: bundle.actions,
            anchor: bundle.anchor,
            proof: bundle.proof,
            binding_signature: bundle.binding_signature,
            nonce: 1,
            user_fee_increase: 0,
            signature_public_key_id: 2,
            signature: BinaryData::new(vec![8; 65]),
        })
        .into()
    };
    (shield_from([1; 32]), shield_from([2; 32]))
}

/// The authorization step verifies a bundle witness for the transition execution reads: its own
/// witness authorizes it; the witness of another transition does not, though it is a valid
/// witness of a bundle of the same shape; nor does its own witness with one byte of the proof,
/// of the binding signature or of a spend authorization signature changed. An authorization that
/// verifies nothing authorizes it, as a node that executes without the witness relies on, and
/// the execution input, which holds no witness, does not authorize itself. Generation 3 of the
/// shielded proof check answers as generation 2 does for each, with the transition as its own
/// authorization.
#[test]
fn should_authorize_a_bundle_only_with_its_own_witness() {
    let platform_version = PlatformVersion::latest();
    let (shield, other_shield) = shields_from_two_identities();
    let input = ExecutionInput::from_legacy_form(&shield, 0, platform_version)
        .expect("expected the execution input");
    let executed = input.state_transition();

    assert!(shield
        .authorize_shielded_bundles(executed, platform_version)
        .expect("expected the authorization to run")
        .is_valid());
    assert!(WitnessOmitted
        .authorize_shielded_bundles(executed, platform_version)
        .expect("expected the authorization to run")
        .is_valid());

    let corrupted = |corrupt: fn(&mut ShieldFromIdentityTransitionV0)| -> StateTransition {
        let mut transition = shield.clone();
        let StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(v0)) =
            &mut transition
        else {
            panic!("expected a shield from identity");
        };
        corrupt(v0);
        transition
    };
    let refused_witnesses = [
        other_shield,
        executed.clone(),
        corrupted(|v0| v0.proof[100] ^= 0x01),
        corrupted(|v0| v0.binding_signature[3] ^= 0x01),
        corrupted(|v0| v0.actions[1].spend_auth_sig[3] ^= 0x01),
    ];
    for witness in refused_witnesses {
        let result = witness
            .authorize_shielded_bundles(executed, platform_version)
            .expect("expected the authorization to run");
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::StateError(
                StateError::InvalidShieldedProofError(_)
            )]
        );
        // The witness checked by generation 2 on the transition it belongs to answers alike
        // when it is that transition's witness
        let generation_3 = validate_shielded_proof(
            ShieldedProofToCheck::ExecutionInput {
                execution_input: &input,
                authorization: &witness,
            },
            &TEST_PLATFORM_V7,
        )
        .expect("expected the check to run");
        assert_eq!(format!("{generation_3:?}"), format!("{result:?}"));
    }

    for transition in [shield.clone(), corrupted(|v0| v0.proof[100] ^= 0x01)] {
        let generation_2 = validate_shielded_proof(
            ShieldedProofToCheck::LegacyForm(&transition),
            &TEST_PLATFORM_V9,
        )
        .expect("expected the check to run");
        let generation_3 = validate_shielded_proof(
            ShieldedProofToCheck::LegacyForm(&transition),
            &TEST_PLATFORM_V7,
        )
        .expect("expected the check to run");
        assert_eq!(format!("{generation_3:?}"), format!("{generation_2:?}"));
    }
}
