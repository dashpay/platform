use super::super::super::test_helpers::{
    check_tx_errors, process_transition_and_commit, test_orchard_recipient, TestOrchardProver,
};
use super::super::super::tests::{create_token_contract_with_owner_identity, setup_identity};
use super::*;
use crate::execution::validation::state_transition::processor::traits::shielded_proof::{
    StateTransitionShieldedMinimumFeeValidationV0, StateTransitionShieldedProofValidationV0,
};
use dpp::dash_to_credits;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::associated_token::token_configuration::{
    accessors::{v0::TokenConfigurationV0Setters, v1::TokenConfigurationV1Setters},
    TokenConfiguration,
};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::shielded::builder::build_token_shield_transition;
use dpp::shielded::{
    builder::serialize_authorized_bundle, compute_token_purchase_from_shielded_pool_fee,
    compute_token_shielded_transfer_with_shielded_fee_fee,
    compute_token_unshield_with_shielded_fee_fee, token_pool_fee_bundle_extra_sighash_data,
    token_pool_paid_fee_binding_extra_sighash_data,
    token_purchase_from_shielded_pool_extra_sighash_data,
    token_shielded_transfer_with_shielded_fee_extra_sighash_data,
    token_unshield_with_shielded_fee_extra_sighash_data,
    TOKEN_PURCHASE_FROM_SHIELDED_POOL_TYPE as PURCHASE,
    TOKEN_SHIELDED_TRANSFER_WITH_SHIELDED_FEE_TYPE as TRANSFER,
    TOKEN_UNSHIELD_WITH_SHIELDED_FEE_TYPE as UNSHIELD,
};
use dpp::state_transition::{
    token_purchase_from_shielded_pool_transition::{
        methods::TokenPurchaseFromShieldedPoolTransitionMethodsV0,
        TokenPurchaseFromShieldedPoolTransition as Purchase,
    },
    token_shielded_transfer_with_shielded_fee_transition::{
        methods::TokenShieldedTransferWithShieldedFeeTransitionMethodsV0,
        TokenShieldedTransferWithShieldedFeeTransition as SendTokens,
    },
    token_unshield_with_shielded_fee_transition::{
        methods::TokenUnshieldWithShieldedFeeTransitionMethodsV0,
        TokenUnshieldWithShieldedFeeTransition as Unshield,
    },
    StateTransitionStructureValidation,
};
use dpp::tokens::calculate_token_id;
use drive::drive::shielded::paths::token_shielded_pool_anchors_path;
use drive::grovedb::Element;
use grovedb_commitment_tree::{Flags, Proof};

// Build both sides together so the token signature binds the fee commitment and
// the fee signature covers the signed token actions. Purchases need multiple
// outputs here, whereas the wallet's purchase builder creates just one.
fn pair(kind: u8, n: usize, m: usize, contract: [u8; 32], index: u64) -> StateTransition {
    let version = PlatformVersion::latest();
    let mut rng = StdRng::seed_from_u64((index << 8) | u64::from(kind));
    let seed = 2 * index + 1;
    let id = calculate_token_id(&contract, 0);
    let recipient = [3; 32];
    let sk = SpendingKey::from_bytes([7; 32]).unwrap();
    let fvk = FullViewingKey::from(&sk);
    let ask = SpendAuthorizingKey::from(&sk);
    let address = fvk.address_at(0u32, Scope::External);
    let price = 1000;
    let (builder, credit, extra) = match kind {
        TRANSFER => (
            spending_bundle(&fvk, n, seed, 0),
            compute_token_shielded_transfer_with_shielded_fee_fee(n, m, version).unwrap(),
            token_shielded_transfer_with_shielded_fee_extra_sighash_data(&id, version).unwrap(),
        ),
        UNSHIELD => (
            spending_bundle(&fvk, n, seed, 1),
            compute_token_unshield_with_shielded_fee_fee(n, m, version).unwrap(),
            token_unshield_with_shielded_fee_extra_sighash_data(&id, &recipient, 1, version)
                .unwrap(),
        ),
        PURCHASE => {
            let mut outputs = Builder::<DashMemo>::new(
                BundleType::Transactional {
                    flags: Flags::SPENDS_DISABLED,
                    bundle_required: false,
                },
                Anchor::empty_tree(),
            );
            for _ in 0..n {
                outputs
                    .add_output(None, address, NoteValue::from_raw(1), [0; 36])
                    .unwrap();
            }
            (
                outputs,
                price + compute_token_purchase_from_shielded_pool_fee(n, m, version).unwrap(),
                token_purchase_from_shielded_pool_extra_sighash_data(&id, n as u64, price, version)
                    .unwrap(),
            )
        }
        _ => unreachable!(),
    };
    let (token, _) = builder.build::<i64>(&mut rng).unwrap().unwrap();
    let (fee, _) = spending_bundle(&fvk, m, seed + 1, credit)
        .build::<i64>(&mut rng)
        .unwrap()
        .unwrap();
    let commitment = fee.commitment().into();
    let extra =
        token_pool_paid_fee_binding_extra_sighash_data(extra, &commitment, version).unwrap();
    let hash = compute_platform_sighash(&token.commitment().into(), &extra);
    let keys = std::slice::from_ref(&ask);
    let token = orchard_prover::create_proof(token, get_proving_key(), &mut rng)
        .unwrap()
        .apply_signatures(&mut rng, hash, if kind == PURCHASE { &[] } else { keys })
        .unwrap();
    let t = serialize_authorized_bundle(&token);
    let extra = token_pool_fee_bundle_extra_sighash_data(kind, &id, &t.actions, version).unwrap();
    let hash = compute_platform_sighash(&commitment, &extra);
    let fee = orchard_prover::create_proof(fee, get_proving_key(), &mut rng)
        .unwrap()
        .apply_signatures(rng, hash, keys)
        .unwrap();
    let f = serialize_authorized_bundle(&fee);
    assert_eq!((t.actions.len(), f.actions.len()), (n, m));
    assert_eq!(f.value_balance, credit as i64);
    match kind {
        TRANSFER => SendTokens::try_from_bundles(
            contract.into(),
            0,
            id.into(),
            t.actions,
            t.anchor,
            t.proof,
            t.binding_signature,
            f.actions,
            f.anchor,
            f.proof,
            f.binding_signature,
            credit,
            version,
        ),
        UNSHIELD => Unshield::try_from_bundles(
            contract.into(),
            0,
            id.into(),
            recipient.into(),
            1,
            t.actions,
            t.anchor,
            t.proof,
            t.binding_signature,
            f.actions,
            f.anchor,
            f.proof,
            f.binding_signature,
            credit,
            version,
        ),
        PURCHASE => Purchase::try_from_bundles(
            contract.into(),
            0,
            id.into(),
            n as u64,
            price,
            t.actions,
            t.anchor,
            t.proof,
            t.binding_signature,
            f.actions,
            f.anchor,
            f.proof,
            f.binding_signature,
            credit,
            version,
        ),
        _ => unreachable!(),
    }
    .unwrap()
}

fn maximum_pair_actions(version: &PlatformVersion) -> usize {
    let limit = version.system_limits.max_state_transition_size as usize;
    let cap = usize::from(version.system_limits.max_shielded_transition_actions);
    // Even without envelope, anchors, signatures on bundles and length prefixes,
    // the next total cannot fit. Verify attainability with the actual serializer.
    (2..=2 * cap)
        .rev()
        .find(|&count| {
            Proof::expected_proof_size(count)
                + Proof::expected_proof_size(0)
                + count * (4 * 32 + 216 + 64)
                <= limit
        })
        .unwrap()
}

#[test]
#[ignore = "release benchmark"]
fn should_measure_maximum_pairs() {
    if cfg!(debug_assertions) {
        panic!("run with --release");
    }
    warmup_shielded_verifying_key();
    let version = PlatformVersion::latest();
    let limit = version.system_limits.max_state_transition_size as usize;
    let cap = usize::from(version.system_limits.max_shielded_transition_actions);
    let maximum = maximum_pair_actions(version);
    for (kind, n) in [
        (TRANSFER, cap),
        (UNSHIELD, maximum / 2),
        (PURCHASE, maximum - cap),
    ] {
        let m = maximum - n;
        let mut transition = pair(kind, n, m, [2; 32], 0);
        let raw = transition.serialize_to_bytes().unwrap();
        assert!(raw.len() <= limit);
        assert_eq!(
            StateTransition::deserialize_from_bytes_untrusted_exact_in_version(&raw, version)
                .unwrap(),
            transition
        );
        assert!(transition
            .validate_minimum_shielded_fee(0, version)
            .unwrap()
            .is_valid());
        for case in ["valid", "fee_proof"] {
            if case == "fee_proof" {
                let proof = match &mut transition {
                    StateTransition::TokenShieldedTransferWithShieldedFee(SendTokens::V0(t)) => {
                        assert!(t.validate_structure(version).is_valid());
                        &mut t.fee_proof
                    }
                    StateTransition::TokenUnshieldWithShieldedFee(Unshield::V0(t)) => {
                        assert!(t.validate_structure(version).is_valid());
                        &mut t.fee_proof
                    }
                    StateTransition::TokenPurchaseFromShieldedPool(Purchase::V0(t)) => {
                        assert!(t.validate_structure(version).is_valid());
                        &mut t.fee_proof
                    }
                    _ => unreachable!(),
                };
                corrupt(proof);
                assert_invalid(&transition.validate_shielded_proof(version).unwrap().errors);
            }
            let samples = sample(
                || {
                    transition
                        .validate_shielded_proof(version)
                        .unwrap()
                        .is_valid()
                },
                case == "valid",
            );
            report(
                json!({
                    "path": "pair", "case": case, "kind": kind, "actions": maximum,
                    "split": [n,m], "bytes": raw.len(), "limit": limit,
                }),
                &samples,
            );
        }
    }
}

#[tokio::test]
#[ignore = "release benchmark"]
async fn should_measure_maximum_pair_blocks() {
    if cfg!(debug_assertions) {
        panic!("run with --release");
    }
    warmup_shielded_verifying_key();
    let version = PlatformVersion::latest();
    let limit = version.system_limits.max_state_transition_size as usize;
    let n = usize::from(version.system_limits.max_shielded_transition_actions);
    let m = maximum_pair_actions(version) - n;
    // Confirm this conservative count against the actual encoding below.
    let count = BLOCK_BYTES / limit;
    let supply = NOTE_VALUE * (count * n) as u64;
    let mut node = setup_platform();
    let (owner, signer, key) = setup_identity(&mut node, 9401, dash_to_credits!(0.5));
    let (contract, token_id) = create_token_contract_with_owner_identity(
        &mut node,
        owner.id(),
        Some(|config: &mut TokenConfiguration| {
            config.set_base_supply(supply);
            config.set_has_shielded_pool(true);
        }),
        None,
        None,
        None,
        version,
    );
    let shield = build_token_shield_transition(
        token_id,
        owner.id(),
        contract.id(),
        0,
        &test_orchard_recipient(),
        supply,
        [0; 36],
        None,
        &key,
        2,
        0,
        &signer,
        &TestOrchardProver,
        version,
    )
    .await
    .unwrap();
    let funded = process_transition_and_commit(&node, shield, version);
    assert!(
        matches!(
            funded.execution_results().as_slice(),
            [StateTransitionExecutionResult::SuccessfulExecution { .. }]
        ),
        "{:?}",
        funded.execution_results()
    );

    // Use disjoint notes for the continuous first-time CheckTx caller.
    set_pool_total_balance(&node, NOTE_VALUE * (count * m + n) as u64);
    let mut background = prove_transfer(n, 0);
    insert_anchor_into_state(&node, &background.anchor);
    assert!(check_tx_errors(
        &node,
        &StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(background.clone()))
    )
    .is_empty());
    corrupt(&mut background.proof);
    let bad = encode(background);

    let contract_id = contract.id().to_buffer();
    let mut block = Vec::with_capacity(count);
    for from in (0..count).step_by(8) {
        let batch: Vec<_> = (from..count.min(from + 8))
            .into_par_iter()
            .map(|i| pair(TRANSFER, n, m, contract_id, i as u64))
            .collect();
        for transition in batch {
            let StateTransition::TokenShieldedTransferWithShieldedFee(SendTokens::V0(t)) =
                &transition
            else {
                unreachable!()
            };
            node.drive
                .grove
                .insert(
                    &token_shielded_pool_anchors_path(token_id.as_bytes()),
                    &t.token_anchor,
                    Element::new_item(1u64.to_be_bytes().to_vec()),
                    None,
                    None,
                    &version.drive.grove_version,
                )
                .unwrap()
                .unwrap();
            insert_anchor_into_state(&node, &t.fee_anchor);
            block.push(transition.serialize_to_bytes().unwrap());
        }
        eprintln!(
            "Prepared {}/{count} token transfers of {n} + {m} actions",
            block.len()
        );
    }
    let size = block[0].len();
    assert!(size <= limit && block.iter().all(|tx| tx.len() == size));
    assert_eq!(block.len(), BLOCK_BYTES / size);
    let mut shape = json!({"kind": TRANSFER, "split": [n, m], "actions": n + m});
    time_block(&node, &block, &shape, None, None);
    time_block(&node, &block, &shape, None, Some(&bad));

    let last = block.last_mut().unwrap();
    let mut transition =
        StateTransition::deserialize_from_bytes_untrusted_exact_in_version(last, version).unwrap();
    let StateTransition::TokenShieldedTransferWithShieldedFee(SendTokens::V0(t)) = &mut transition
    else {
        unreachable!()
    };
    corrupt(&mut t.fee_proof);
    *last = transition.serialize_to_bytes().unwrap();
    assert_eq!(last.len(), size);
    shape["invalid_bundle"] = json!("fee");
    time_block(&node, &block, &shape, Some(count - 1), Some(&bad));
}
