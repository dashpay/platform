use super::*;
use crate::execution::validation::state_transition::test_helpers::setup_platform_at_protocol_version;
use dpp::address_funds::P2pqkhWitnessForm;

#[tokio::test]
async fn should_enforce_pv16_pq_address_reserves_to_the_credit() {
    for existing in [false, true] {
        for strategy in [DeductFromInput(0), ReduceOutput(0)] {
            let full = check_reserve(false, existing, strategy.clone()).await;
            let stored = check_reserve(true, existing, strategy).await;
            assert_eq!(full - stored, 1956, "ML-DSA-65 public key and framing");
        }
    }
}

async fn check_reserve(
    stored: bool,
    existing: bool,
    strategy: AddressFundsFeeStrategyStep,
) -> usize {
    let pv = PlatformVersion::get(16).unwrap();
    let mut signer = TestAddressSigner::new();
    let input = signer.add_p2pqkh([47; 32]);
    if stored {
        signer.set_p2pqkh_witness_form(&input, P2pqkhWitnessForm::UsesStoredPublicKey);
    }
    let output = create_p2pqkh_address(48);
    let initial_output = if existing { LOCK } else { 0 };
    let from_input = matches!(strategy, DeductFromInput(_));
    let funded_transfer = async |reserve: Credits| {
        let spend = if from_input { LOCK } else { reserve };
        let balance = if from_input { spend + reserve } else { spend };
        let mut p = setup_platform_at_protocol_version(pv.protocol_version);
        setup_address_with_balance_and_system_credits(&mut p, input, 0, balance);
        if existing {
            setup_address_with_balance_and_system_credits(&mut p, output, 0, initial_output);
        }
        if stored {
            let ops = p
                .drive
                .store_address_public_key_operations(
                    input,
                    signer.p2pqkh_public_key(&input),
                    &mut None,
                    None,
                    pv,
                )
                .unwrap();
            p.drive
                .apply_batch_low_level_drive_operations(None, None, ops, &mut vec![], &pv.drive)
                .unwrap();
        }
        let raw = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
            BTreeMap::from([(input, (1, spend))]),
            BTreeMap::from([(output, spend)]),
            vec![strategy.clone()],
            &signer,
            0,
            pv,
        )
        .await
        .unwrap()
        .serialize_to_bytes()
        .unwrap();
        (p, raw, spend)
    };

    // Keep the encoded amounts the same width as the initial quote so
    // reducing the reserve cannot change the archive charge.
    let (p, raw, _) = funded_transfer(100_000_000).await;
    let estimate = check(&p, &raw, CheckTxLevel::FirstTimeCheck, pv)
        .unwrap()
        .fee_result
        .unwrap();
    let required = estimate.checked_total_fee().unwrap();
    let archive = 6750 * raw.len() as u64;
    assert_eq!(estimate.archive_fee, archive);
    for reserve in [required, required - 1] {
        let (p, signed, spend) = funded_transfer(reserve).await;
        assert_eq!(signed.len(), raw.len());
        let first = check(&p, &signed, CheckTxLevel::FirstTimeCheck, pv);
        let before = state_root(&p);
        let result = execute(&p, signed, pv);
        if reserve < required {
            assert_matches!(
                first.err().unwrap().as_slice(),
                [ConsensusError::StateError(StateError::AddressesNotEnoughFundsError(error))]
                    if error.required_balance() == required
            );
            assert_matches!(
                result,
                Outcome::UnpaidConsensusError(ConsensusError::StateError(
                    StateError::AddressesNotEnoughFundsError(error)
                )) if error.required_balance() == required
            );
            assert_eq!(state_root(&p), before);
            continue;
        }
        let estimate = first.unwrap().fee_result.unwrap();
        assert_eq!(estimate.checked_total_fee().unwrap(), required);
        let fee = successful(result, pv);
        assert_eq!(fee.archive_fee, archive);
        let paid = fee.checked_total_fee().unwrap();
        assert_eq!(
            address_balance(&p, input),
            if from_input { required - paid } else { 0 }
        );
        assert_eq!(
            address_balance(&p, output),
            initial_output + spend - if from_input { 0 } else { paid }
        );
    }
    raw.len()
}
