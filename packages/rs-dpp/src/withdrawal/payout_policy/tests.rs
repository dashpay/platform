use super::*;
use dashcore::consensus::{deserialize, serialize};
use dashcore::transaction::special_transaction::asset_unlock::qualified_asset_unlock::ASSET_UNLOCK_TX_SIZE;
use dashcore::{ProTxHash, PubkeyHash, ScriptHash};

fn p2pkh(hash: u8) -> ScriptBuf {
    ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([hash; 20]))
}

fn p2sh(hash: u8) -> ScriptBuf {
    ScriptBuf::new_p2sh(&ScriptHash::from_byte_array([hash; 20]))
}

fn policy(entries: impl IntoIterator<Item = (ScriptBuf, u16)>) -> PayoutPolicy {
    PayoutPolicy::new(
        entries
            .into_iter()
            .map(|(script, share_bps)| PayoutPolicyEntry { script, share_bps })
            .collect(),
    )
    .unwrap()
}

fn policy_from_mask(count: usize, p2pkh_mask: usize) -> PayoutPolicy {
    let share = TOTAL_SHARE_BPS / count as u16;
    policy((0..count).map(|index| {
        let hash = index as u8;
        let script = if (p2pkh_mask >> index) & 1 == 1 {
            p2pkh(hash)
        } else {
            p2sh(hash)
        };
        let bps = if index == count - 1 {
            TOTAL_SHARE_BPS - share * index as u16
        } else {
            share
        };
        (script, bps)
    }))
}

fn credits(duffs: u64) -> Credits {
    duffs * CREDITS_PER_DUFF
}

#[test]
fn should_reject_invalid_counts_shares_and_script_encodings() {
    let entry = |script, share_bps| PayoutPolicyEntry { script, share_bps };
    assert_eq!(PayoutPolicy::new(vec![]), Err(PayoutError::InvalidCount(0)));
    assert_eq!(
        PayoutPolicy::new((0..9).map(|i| entry(p2pkh(i), 1_000)).collect()),
        Err(PayoutError::InvalidCount(9))
    );
    for share_bps in [0, 99, 10_001, u16::MAX] {
        assert_eq!(
            PayoutPolicy::new(vec![entry(p2pkh(1), share_bps)]),
            Err(PayoutError::InvalidShare {
                index: 0,
                share_bps
            })
        );
    }
    for sum in [9_999, 10_001] {
        assert_eq!(
            PayoutPolicy::new(vec![entry(p2pkh(1), 1_000), entry(p2sh(1), sum - 1_000)]),
            Err(PayoutError::InvalidShareSum(u32::from(sum)))
        );
    }
    let mut bad_opcode = p2sh(1).into_bytes();
    bad_opcode[1] = 0x4c; // OP_PUSHDATA1 in place of the canonical 20-byte push
    let mut extra_byte = p2pkh(1).into_bytes();
    extra_byte.push(0);
    for script in [
        ScriptBuf::new(),
        ScriptBuf::from_bytes(bad_opcode),
        ScriptBuf::from_bytes(extra_byte),
    ] {
        assert_eq!(
            PayoutPolicy::new(vec![entry(script, 10_000)]),
            Err(PayoutError::InvalidScript(0))
        );
    }
    assert_eq!(
        PayoutPolicy::new(vec![entry(p2pkh(1), 6_000), entry(p2pkh(1), 4_000)]),
        Err(PayoutError::DuplicateScript(1))
    );
    assert_eq!(
        policy([(p2pkh(1), 100), (p2sh(1), 9_900)]).entries().len(),
        2
    );
}

#[test]
fn should_commit_the_canonical_owner_bytes_and_ordered_typed_entries() {
    let raw_owner = std::array::from_fn(|i| i as u8);
    let pro_tx_hash =
        ProTxHash::from_hex("1f1e1d1c1b1a191817161514131211100f0e0d0c0b0a09080706050403020100")
            .unwrap();
    assert_eq!(pro_tx_hash.to_byte_array(), raw_owner);
    let owner_id = Identifier::new(pro_tx_hash.to_byte_array());
    let script_a = p2pkh(0x11);
    let script_b = p2sh(0x11);
    assert_eq!(
        hex::encode(script_a.as_bytes()),
        "76a914111111111111111111111111111111111111111188ac"
    );
    assert_eq!(
        hex::encode(script_b.as_bytes()),
        "a914111111111111111111111111111111111111111187"
    );
    let a = policy([(script_a.clone(), 6_000), (script_b.clone(), 4_000)]);
    let hash_a = a.commitment(&owner_id);
    assert_eq!(
        hex::encode(hash_a),
        "08d614cc25376289bc29025fe577e18f7e49abbb91d11301e5278107b52fccc6"
    );
    let mut reversed_owner = raw_owner;
    reversed_owner.reverse();
    assert_ne!(a.commitment(&Identifier::new(reversed_owner)), hash_a);

    let b = policy([(script_b.clone(), 4_000), (script_a.clone(), 6_000)]);
    assert_ne!(b.commitment(&owner_id), hash_a);
    let restored = policy(
        b.entries()
            .iter()
            .rev()
            .map(|e| (e.script.clone(), e.share_bps)),
    );
    assert_eq!(restored.commitment(&owner_id), hash_a);

    assert_ne!(
        policy([(script_a, 10_000)]).commitment(&owner_id),
        policy([(script_b, 10_000)]).commitment(&owner_id)
    );
}

#[test]
fn should_charge_for_the_consensus_encoded_size_of_all_script_combinations() {
    let platform_version = PlatformVersion::latest();
    for count in 1..=8 {
        for mask in 0usize..(1 << count) {
            let policy = policy_from_mask(count, mask);
            let pkhs = mask.count_ones();
            let expected = 156 + 34 * pkhs + 32 * (count as u32 - pkhs);
            let rate = 6_765;
            let gross_duffs = 10_000_000;
            let payment = policy
                .calculate_withdrawal(credits(gross_duffs), rate, platform_version)
                .unwrap();
            let mut exemplar = policy.asset_unlock_fee_exemplar();
            exemplar.output = payment.outputs.clone();
            let payload = exemplar.special_transaction_payload.as_mut().unwrap();
            let AssetUnlockPayloadType(payload) = payload else {
                panic!("expected Asset Unlock payload");
            };
            payload.base.index = u64::MAX;
            payload.base.fee = payment.core_fee_duffs;
            payload.request_info.request_height = u32::MAX;
            payload.request_info.quorum_hash = QuorumHash::from_byte_array([0x43; 32]);
            payload.quorum_sig = BLSSignature::from([0x65; 96]);
            let encoded = serialize(&exemplar);
            assert_eq!(encoded.len(), expected as usize);
            assert_eq!(policy.asset_unlock_size().unwrap(), expected);
            assert_eq!(payment.core_fee_duffs, expected * rate);
            let decoded: Transaction = deserialize(&encoded).unwrap();
            assert_eq!(decoded.output, payment.outputs);
            assert_eq!(
                payment
                    .outputs
                    .iter()
                    .map(|output| output.value)
                    .sum::<u64>()
                    + u64::from(payment.core_fee_duffs),
                gross_duffs
            );
        }
    }
    assert_eq!(
        policy_from_mask(1, 1).asset_unlock_size().unwrap() as usize,
        ASSET_UNLOCK_TX_SIZE
    );
    assert_eq!(policy_from_mask(8, 0xff).asset_unlock_size().unwrap(), 428);
}

#[test]
fn should_assign_the_dip_rounding_remainder_to_the_final_entry() {
    for (shares, expected) in [
        ([3_333, 3_333, 3_334], [3_333, 3_333, 3_335]),
        ([3_334, 3_333, 3_333], [3_334, 3_333, 3_334]),
    ] {
        let policy = policy([p2pkh(1), p2sh(2), p2pkh(3)].into_iter().zip(shares));
        let fee = u64::from(policy.asset_unlock_size().unwrap());
        let payment = policy
            .calculate_withdrawal(credits(10_001 + fee), 1, PlatformVersion::latest())
            .unwrap();
        assert_eq!(
            payment
                .outputs
                .iter()
                .map(|output| output.value)
                .collect::<Vec<_>>(),
            expected
        );
    }
}

#[test]
fn should_enforce_the_floor_for_each_output_individually() {
    let platform_version = PlatformVersion::latest();
    let policy = policy([(p2pkh(1), 100), (p2sh(2), 9_900)]);
    let fee = u64::from(policy.asset_unlock_size().unwrap());
    for (net, first_duffs) in [(99_999, 999), (100_000, 1_000), (100_100, 1_001)] {
        let result = policy.calculate_withdrawal(credits(net + fee), 1, platform_version);
        if first_duffs == 999 {
            assert_eq!(
                result,
                Err(PayoutError::OutputBelowMinimum {
                    index: 0,
                    min_duffs: 1_000
                })
            );
        } else {
            assert_eq!(result.unwrap().outputs[0].value, first_duffs);
        }
    }
    let single = policy_from_mask(1, 0);
    let fee = u64::from(single.asset_unlock_size().unwrap());
    assert_eq!(
        single.calculate_withdrawal(credits(999 + fee), 1, platform_version),
        Err(PayoutError::OutputBelowMinimum {
            index: 0,
            min_duffs: 1_000
        })
    );
    for net in [1_000, 1_001] {
        assert_eq!(
            single
                .calculate_withdrawal(credits(net + fee), 1, platform_version)
                .unwrap()
                .outputs[0]
                .value,
            net
        );
    }
}

#[test]
fn should_reject_invalid_stateless_amounts_and_fee_rates() {
    let platform_version = PlatformVersion::latest();
    for gross in [0, 1, 1_001] {
        assert_eq!(
            validate_withdrawal_structure(gross, 1, platform_version),
            Err(PayoutError::InvalidGrossAmount(gross))
        );
    }
    let max_credits = platform_version.system_limits.max_withdrawal_amount;
    assert_eq!(
        validate_withdrawal_structure(max_credits + CREDITS_PER_DUFF, 1, platform_version),
        Err(PayoutError::MaximumWithdrawalExceeded { max_credits })
    );
    for rate in [1, 2, 3, 5, 4_181, 6_765] {
        assert_eq!(
            validate_withdrawal_structure(max_credits, rate, platform_version),
            Ok(())
        );
    }
    for rate in [0, 4, 6_764, 10_946, u32::MAX] {
        assert_eq!(
            validate_withdrawal_structure(max_credits, rate, platform_version),
            Err(PayoutError::InvalidFeeRate(rate))
        );
    }
}

#[test]
fn should_reject_fee_overflow_and_fees_that_consume_the_gross() {
    let mut platform_version = PlatformVersion::latest().clone();
    let policy = policy_from_mask(1, 1);
    for gross in [189, 190] {
        assert_eq!(
            policy.calculate_withdrawal(credits(gross), 1, &platform_version),
            Err(PayoutError::FeeConsumesGross { fee_duffs: 190 })
        );
    }
    let rate = 39_088_169; // Fibonacci, but the fee for this rate does not fit in a u32.
    platform_version.system_limits.max_core_fee_per_byte = Some(rate);
    assert_eq!(
        policy.calculate_withdrawal(credits(1_000), rate, &platform_version),
        Err(PayoutError::ArithmeticOverflow)
    );
    assert_eq!(
        policy.minimum_gross_credits(rate, &platform_version),
        Err(PayoutError::ArithmeticOverflow)
    );
    // A wide intermediate preserves the split even when the product exceeds u64.
    let equal = policy_from_mask(2, 1);
    assert_eq!(
        equal.split_amounts(u64::MAX).unwrap(),
        [u64::MAX / 2, u64::MAX / 2 + 1]
    );
}

#[test]
fn should_preview_the_first_amount_even_when_last_output_is_not_monotone() {
    let policy = policy([
        (p2pkh(1), 3_300),
        (p2pkh(2), 3_300),
        (p2pkh(3), 3_300),
        (p2sh(4), 100),
    ]);
    let mut platform_version = PlatformVersion::latest().clone();
    let fee = u64::from(policy.asset_unlock_size().unwrap());
    let minimum = credits(99_703 + fee);
    assert_eq!(
        policy.minimum_gross_credits(1, &platform_version),
        Ok(minimum)
    );
    let payment = policy
        .calculate_withdrawal(minimum, 1, &platform_version)
        .unwrap();
    assert_eq!(payment.outputs[3].value, 1_000);
    assert_eq!(
        policy.calculate_withdrawal(minimum + credits(1), 1, &platform_version),
        Err(PayoutError::OutputBelowMinimum {
            index: 3,
            min_duffs: 1_000
        })
    );
    platform_version.system_limits.max_withdrawal_amount = minimum + credits(1);
    assert_eq!(
        policy.minimum_gross_credits(1, &platform_version),
        Ok(minimum)
    );
    platform_version.system_limits.max_withdrawal_amount = minimum - 1;
    assert_eq!(
        policy.minimum_gross_credits(1, &platform_version),
        Err(PayoutError::MaximumWithdrawalExceeded {
            max_credits: minimum - 1
        })
    );
}

#[test]
fn should_preview_the_exact_whole_duff_gross_for_every_recipient() {
    let platform_version = PlatformVersion::latest();
    for policy in [
        policy_from_mask(1, 0),
        policy_from_mask(1, 1),
        policy_from_mask(2, 1),
        policy_from_mask(8, 0x55),
        policy([(p2sh(1), 100), (p2pkh(2), 9_900)]),
        policy([(p2sh(1), 9_900), (p2pkh(2), 100)]),
    ] {
        for rate in [1, 6_765] {
            let min = policy
                .minimum_gross_credits(rate, platform_version)
                .unwrap();
            assert!(min.is_multiple_of(CREDITS_PER_DUFF));
            let payment = policy
                .calculate_withdrawal(min, rate, platform_version)
                .unwrap();
            assert!(payment.outputs.iter().all(|output| output.value >= 1_000));
            assert!(policy
                .calculate_withdrawal(min - credits(1), rate, platform_version)
                .is_err());
        }
    }
}

#[test]
fn should_round_a_versioned_credit_floor_up_to_whole_duffs() {
    let mut platform_version = PlatformVersion::latest().clone();
    platform_version.system_limits.min_withdrawal_amount = 1_000_001;
    let policy = policy_from_mask(1, 1);
    let min = policy.minimum_gross_credits(1, &platform_version).unwrap();
    assert_eq!(min, credits(1_001 + 190));
    assert_eq!(
        policy
            .calculate_withdrawal(min, 1, &platform_version)
            .unwrap()
            .outputs[0]
            .value,
        1_001
    );
}

#[test]
fn should_round_trip_the_exact_bounded_outputs_blob() {
    let platform_version = PlatformVersion::latest();
    for (count, mask, expected_len) in [
        (1, 0, 33),
        (1, 1, 35),
        (2, 1, 67),
        (8, 0x55, 265),
        (8, 0xff, 273),
    ] {
        let policy = policy_from_mask(count, mask);
        let payment = policy
            .calculate_withdrawal(credits(1_000_000), 1, platform_version)
            .unwrap();
        let net = 1_000_000 - u64::from(payment.core_fee_duffs);
        let encoded = encode_outputs(&payment.outputs, net).unwrap();
        assert_eq!(encoded.len(), expected_len);
        assert_eq!(encoded[0], count as u8);
        assert_eq!(encoded[1], payment.outputs[0].script_pubkey.len() as u8);
        let end = 2 + usize::from(encoded[1]);
        assert_eq!(
            &encoded[2..end],
            payment.outputs[0].script_pubkey.as_bytes()
        );
        assert_eq!(
            &encoded[end..end + 8],
            &payment.outputs[0].value.to_le_bytes()
        );
        assert_eq!(decode_outputs(&encoded, net).unwrap(), payment.outputs);
    }
}

#[test]
fn should_keep_previously_accepted_outputs_decodable_after_limits_change() {
    let admission_version = &PLATFORM_V16;
    let policy = policy([(p2pkh(1), 100), (p2sh(1), 9_900)]);
    let gross = policy.minimum_gross_credits(1, admission_version).unwrap();
    let withdrawal = policy
        .calculate_withdrawal(gross, 1, admission_version)
        .unwrap();
    let net = gross / CREDITS_PER_DUFF - u64::from(withdrawal.core_fee_duffs);
    let blob = encode_outputs(&withdrawal.outputs, net).unwrap();

    let mut later_version = admission_version.clone();
    later_version.system_limits.min_withdrawal_amount = credits(2_000);
    assert!(matches!(
        policy.calculate_withdrawal(gross, 1, &later_version),
        Err(PayoutError::OutputBelowMinimum { .. })
    ));
    later_version.system_limits.max_withdrawal_amount = credits(net - 1);
    assert!(matches!(
        policy.calculate_withdrawal(gross, 1, &later_version),
        Err(PayoutError::MaximumWithdrawalExceeded { .. })
    ));
    assert_eq!(decode_outputs(&blob, net).unwrap(), withdrawal.outputs);
}

#[test]
fn should_reject_truncated_trailing_or_invalid_frozen_outputs() {
    let outputs = [
        TxOut {
            value: 1_000,
            script_pubkey: p2pkh(1),
        },
        TxOut {
            value: 2_000,
            script_pubkey: p2sh(1),
        },
    ];
    let blob = encode_outputs(&outputs, 3_000).unwrap();
    for len in 0..blob.len() {
        assert!(decode_outputs(&blob[..len], 3_000).is_err());
    }
    for invalid in [
        [blob.as_slice(), &[0]].concat(),
        vec![0; MAX_OUTPUTS_BLOB_LEN + 1],
    ] {
        assert_eq!(
            decode_outputs(&invalid, 3_000),
            Err(PayoutError::MalformedOutputs)
        );
    }
    for count in [0, 9, u8::MAX] {
        let mut invalid = blob.clone();
        invalid[0] = count;
        assert_eq!(
            decode_outputs(&invalid, 3_000),
            Err(PayoutError::InvalidCount(count.into()))
        );
    }
    for (index, value) in [(1, 24), (1, 255), (2, 0)] {
        let mut invalid = blob.clone();
        invalid[index] = value;
        assert_eq!(
            decode_outputs(&invalid, 3_000),
            Err(PayoutError::InvalidScript(0))
        );
    }
    for below_minimum in [0u64, 999] {
        let mut invalid = blob.clone();
        invalid[27..35].copy_from_slice(&below_minimum.to_le_bytes());
        assert_eq!(
            decode_outputs(&invalid, 2_000 + below_minimum),
            Err(PayoutError::OutputBelowMinimum {
                index: 0,
                min_duffs: 1_000
            })
        );
    }
    let mut overflow = blob.clone();
    overflow[27..35].copy_from_slice(&u64::MAX.to_le_bytes());
    assert_eq!(
        decode_outputs(&overflow, u64::MAX),
        Err(PayoutError::ArithmeticOverflow)
    );
    assert_eq!(
        decode_outputs(&blob, 3_001),
        Err(PayoutError::InvalidOutputSum {
            actual_duffs: 3_000,
            expected_duffs: 3_001
        })
    );
    assert!(encode_outputs(&outputs, 2_999).is_err());
    let mut duplicates = blob;
    duplicates.splice(35..59, [vec![25], p2pkh(1).into_bytes()].concat());
    assert_eq!(
        decode_outputs(&duplicates, 3_000),
        Err(PayoutError::DuplicateScript(1))
    );
}
