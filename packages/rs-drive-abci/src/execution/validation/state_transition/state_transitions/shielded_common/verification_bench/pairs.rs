use super::*;
use crate::execution::validation::state_transition::processor::traits::shielded_proof::{
    StateTransitionShieldedMinimumFeeValidationV0, StateTransitionShieldedProofValidationV0,
};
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
use grovedb_commitment_tree::{Flags, Proof};

// Build both sides together so the token signature binds the fee commitment and
// the fee signature covers the signed token actions. Purchases need multiple
// outputs here, whereas the wallet's purchase builder creates just one.
fn pair(kind: u8, n: usize, m: usize) -> StateTransition {
    let version = PlatformVersion::latest();
    let mut rng = StdRng::seed_from_u64(kind.into());
    let contract = [2; 32];
    let id = calculate_token_id(&contract, 0);
    let recipient = [3; 32];
    let sk = SpendingKey::from_bytes([7; 32]).unwrap();
    let fvk = FullViewingKey::from(&sk);
    let ask = SpendAuthorizingKey::from(&sk);
    let address = fvk.address_at(0u32, Scope::External);
    let price = 1000;
    let (builder, credit, extra) = match kind {
        TRANSFER => (
            spending_bundle(&fvk, n, 1, 0),
            compute_token_shielded_transfer_with_shielded_fee_fee(n, m, version).unwrap(),
            token_shielded_transfer_with_shielded_fee_extra_sighash_data(&id, version).unwrap(),
        ),
        UNSHIELD => (
            spending_bundle(&fvk, n, 1, 1),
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
    let (fee, _) = spending_bundle(&fvk, m, 2, credit)
        .build::<i64>(&mut rng)
        .unwrap()
        .unwrap();
    let commitment = fee.commitment().into();
    let extra =
        token_pool_paid_fee_binding_extra_sighash_data(extra, &commitment, version).unwrap();
    let hash = compute_platform_sighash(&token.commitment().into(), &extra);
    let keys = std::slice::from_ref(&ask);
    let token = token
        .create_proof(get_proving_key(), &mut rng)
        .unwrap()
        .apply_signatures(&mut rng, hash, if kind == PURCHASE { &[] } else { keys })
        .unwrap();
    let t = serialize_authorized_bundle(&token);
    let extra = token_pool_fee_bundle_extra_sighash_data(kind, &id, &t.actions, version).unwrap();
    let hash = compute_platform_sighash(&commitment, &extra);
    let fee = fee
        .create_proof(get_proving_key(), &mut rng)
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
    // Even without envelope, anchors, signatures on bundles and length prefixes,
    // the next total cannot fit. Verify attainability with the actual serializer.
    let maximum = (2..=2 * cap)
        .rev()
        .find(|&count| {
            Proof::expected_proof_size(count)
                + Proof::expected_proof_size(0)
                + count * (4 * 32 + 216 + 64)
                <= limit
        })
        .unwrap();
    for (kind, n) in [
        (TRANSFER, cap),
        (UNSHIELD, maximum / 2),
        (PURCHASE, maximum - cap),
    ] {
        let m = maximum - n;
        let mut transition = pair(kind, n, m);
        let raw = transition.serialize_to_bytes().unwrap();
        assert!(raw.len() <= limit);
        assert_eq!(
            StateTransition::deserialize_from_bytes_untrusted_exact_in_version(&raw, version)
                .unwrap(),
            transition
        );
        assert!(transition
            .validate_minimum_shielded_fee(version)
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
