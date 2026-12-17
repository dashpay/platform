use super::*;
use dpp::shielded::compute_minimum_shielded_fee;

const ARCHIVE: &PlatformVersion = &TEST_PLATFORM_V11;

fn expected_archive(split: &SplitStateTransitionV0, actions: usize, signer_bytes: u64) -> u64 {
    // The length-prefixed proof, binding signature and per-action witnesses.
    let bundle_bytes = 2_788 + 2_337 * actions as u64;
    6_750 * split.transaction_len() as u64 + 844 * (signer_bytes + bundle_bytes)
}

fn address_balance(p: &Platform, address: PlatformAddress) -> u64 {
    p.drive
        .fetch_balance_and_nonce(&address, None, ARCHIVE)
        .unwrap()
        .unwrap()
        .1
}

#[tokio::test]
async fn should_bill_the_scheduled_p2sh_witness_and_bundle_when_shielding() {
    let mut platforms = [platform(), platform()];
    let [addresses, _] = platforms.each_mut().map(Addresses::funded);
    let address = addresses.p2sh[0];
    let before = address_balance(&platforms[0], address);
    let amount = dash_to_credits!(0.01);
    let raw = build_split_shield_transition(
        &test_orchard_recipient(),
        amount,
        BTreeMap::from([(address, (1, dash_to_credits!(0.1)))]),
        &BTreeMap::from([(address, script_input(&addresses, address, 2))]),
        vec![AddressFundsFeeStrategyStep::DeductFromInput(0)].into(),
        &addresses.signer,
        0,
        &TestOrchardProver,
        [0; 36],
        None,
        ARCHIVE,
    )
    .await
    .unwrap();
    let physical = raw.witness.as_ref().unwrap().len() as u64;
    let (complete, pruned) = mixed_pair(raw);
    let StateTransition::Shield(ShieldTransition::V0(st)) = &complete.transition else {
        panic!("expected a shield")
    };
    let expected = expected_archive(&complete, st.actions.len(), 1_671);
    assert!(expected > 6_750 * complete.transaction_len() as u64 + 844 * physical);
    let paid = commit_mixed(&platforms, &complete, &pruned, true, ARCHIVE);
    assert_eq!(paid.archive_fee, expected);
    for p in &platforms {
        assert_eq!(pool(p), amount);
        assert_eq!(
            address_balance(p, address),
            before - amount - paid.total_base_fee()
        );
    }
}

#[test]
fn should_deduct_the_asset_lock_signature_and_bundle_archive_fee_from_surplus() {
    let platforms = [platform(), platform()];
    let amount = dash_to_credits!(0.9);
    let surplus = create_output_address_for(91, ARCHIVE);
    let (proof, key) = asset_lock(912);
    let (complete, pruned) = mixed_pair(
        build_split_shield_from_asset_lock_transition(
            &test_orchard_recipient(),
            amount,
            proof,
            &key.try_into().unwrap(),
            &TestOrchardProver,
            [0; 36],
            None,
            Some(surplus),
            0,
            ARCHIVE,
        )
        .unwrap(),
    );
    let StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V1(st)) =
        &complete.transition
    else {
        panic!("expected a shield from an asset lock")
    };
    let expected = expected_archive(&complete, st.actions.len(), 66);
    let flat = compute_minimum_shielded_fee(st.actions.len(), ARCHIVE).unwrap() + 50_000_000;
    let paid = commit_mixed(&platforms, &complete, &pruned, true, ARCHIVE);
    assert_eq!(paid.archive_fee, expected);
    assert_eq!(paid.total_base_fee(), flat + expected);
    for p in &platforms {
        assert_eq!(pool(p), amount);
        assert_eq!(
            address_balance(p, surplus),
            dash_to_credits!(1.0) - amount - flat - expected
        );
    }
}

#[tokio::test]
async fn should_bill_the_resolved_identity_signature_and_bundle_on_a_paid_nullifier_refusal() {
    let mut platforms = [platform(), platform()];
    let initial = dash_to_credits!(5.0);
    let [owner, _] = platforms.each_mut().map(|p| {
        let mut owner = sender(p, 923, initial);
        owner.transfer_key = setup_add_key_to_identity(
            p,
            &mut owner.identity,
            &mut owner.signer,
            925,
            3,
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
            KeyType::ML_DSA_65,
            None,
        );
        owner
    });
    let id = owner.identity.id();
    let (complete, pruned) = identity_pair(&owner, dash_to_credits!(0.01), 0, ARCHIVE).await;
    let StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(st)) =
        &complete.transition
    else {
        panic!("expected a shield from an identity")
    };
    assert_eq!(st.signature_public_key_id, owner.transfer_key.id());
    for p in &platforms {
        insert_nullifier_into_state(p, &st.actions[0].nullifier);
    }
    let paid = commit_mixed(&platforms, &complete, &pruned, false, ARCHIVE);
    assert_eq!(
        paid.archive_fee,
        expected_archive(&complete, st.actions.len(), 3_312)
    );
    for p in &platforms {
        assert_eq!(pool(p), 0);
        assert_eq!(nonce(p, id), 1);
        assert_eq!(
            p.drive
                .fetch_identity_balance(id.to_buffer(), None, ARCHIVE)
                .unwrap()
                .unwrap(),
            initial - paid.total_base_fee()
        );
    }
}
