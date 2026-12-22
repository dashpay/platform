use super::super::check_tx::estimate;
use super::*;
use dpp::shielded::compute_minimum_shielded_fee;

const ARCHIVE: &PlatformVersion = &TEST_PLATFORM_V8;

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

fn asset_lock_shield(
    amount: u64,
    proof: AssetLockProof,
    key: Vec<u8>,
    surplus: PlatformAddress,
) -> RawStateTransition {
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
    .unwrap()
}

#[test]
fn should_bill_declared_asset_lock_and_bundle_bytes_on_check_tx_and_recheck() {
    let p = platform();
    let amount = dash_to_credits!(0.9);
    let (proof, key) = asset_lock(912);
    let outpoint = proof.out_point().unwrap();
    let AssetLockProof::Instant(instant) = &proof else {
        panic!("expected an instant lock")
    };
    let script = instant.output().unwrap().script_pubkey.0.clone();
    let raw = asset_lock_shield(amount, proof, key, create_output_address_for(91, ARCHIVE));
    let split = decode(&raw);
    let StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V1(st)) =
        &split.transition
    else {
        panic!("expected a shield from an asset lock")
    };
    let archive = expected_archive(&split, st.actions.len(), 66);
    let flat = compute_minimum_shielded_fee(st.actions.len(), ARCHIVE).unwrap() + 50_000_000;
    let result = estimate(&p, &raw, FirstTimeCheck).unwrap();
    assert_eq!(result.fee_result.unwrap().archive_fee, archive);
    assert_eq!(result.gas_wanted, flat + archive);

    // Recheck only tests affordability against the remaining lock balance.
    let required = amount + flat + archive;
    for (remaining, code) in [(required, 0), (required - 1, 10530)] {
        let value = AssetLockValue::new(
            dash_to_credits!(1.0),
            script.clone(),
            remaining,
            vec![],
            ARCHIVE,
        )
        .unwrap();
        p.drive
            .apply_drive_operations(
                vec![DriveOperation::SystemOperation(
                    SystemOperationType::AddUsedAssetLock {
                        asset_lock_outpoint: Bytes36::new(outpoint.into()),
                        asset_lock_value: value,
                    },
                )],
                true,
                &BlockInfo::default(),
                None,
                ARCHIVE,
            )
            .unwrap();
        let result = check(&p, &raw, Recheck, ARCHIVE);
        assert_eq!(result.code, code);
        assert_eq!(result.gas_wanted, 0);
    }
}

#[test]
fn should_deduct_the_asset_lock_signature_and_bundle_archive_fee_from_surplus() {
    let platforms = [platform(), platform()];
    let amount = dash_to_credits!(0.9);
    let surplus = create_output_address_for(91, ARCHIVE);
    let (proof, key) = asset_lock(912);
    let (complete, pruned) = mixed_pair(asset_lock_shield(amount, proof, key, surplus));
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

#[test]
fn should_replay_split_asset_lock_shield_with_production_transform_and_archive_fee() {
    let version = PlatformVersion::latest();
    let amount = dash_to_credits!(0.9);
    let (proof, key) = asset_lock(912);
    let surplus = create_output_address_for(91, version);
    let (complete, pruned) = mixed_pair(asset_lock_shield(amount, proof, key, surplus));
    let StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V1(st)) =
        &complete.transition
    else {
        panic!("expected a shield from an asset lock")
    };
    // The wire gate is still closed. Decode with the enabled codec, then run replay
    // with the production state's transform, validation and settlement tables.
    let p = platform();
    let replay = apply_checked(
        &p,
        &input(&pruned),
        &WitnessOmitted,
        true,
        |_, _| {},
        version,
    )
    .unwrap();
    assert_eq!(
        replay.1.archive_fee,
        expected_archive(&complete, st.actions.len(), 66)
    );
    assert_eq!(pool(&p), amount);
    let authorized = apply(
        &platform(),
        &complete,
        &SplitStateTransitionAuthorization::new(&complete, ARCHIVE),
        true,
        ARCHIVE,
    )
    .unwrap();
    assert_eq!(replay, authorized);
}
