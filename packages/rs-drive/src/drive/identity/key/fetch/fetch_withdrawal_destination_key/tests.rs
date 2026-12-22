use super::{Drive, FeeResult, PlatformVersion, WithdrawalDestinationKey};
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use dpp::block::block_info::BlockInfo;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::{Identity, KeyType, Purpose, SecurityLevel};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use std::time::Instant;
use WithdrawalDestinationKey::{Disabled, Key, NoTransferKey, TooManyTransferKeys};

fn limit() -> u32 {
    PlatformVersion::latest()
        .system_limits
        .max_transfer_keys_read_for_withdrawal
        .expect("withdrawal limit")
        .into()
}

fn insert(
    drive: &Drive,
    seed: u64,
    ids: impl IntoIterator<Item = u32>,
    enabled: &[u32],
    kind: KeyType,
) -> [u8; 32] {
    let version = PlatformVersion::latest();
    let mut rng = StdRng::seed_from_u64(seed);
    let mut identity = Identity::random_identity(1, Some(seed), version).unwrap();
    identity.add_public_keys(ids.into_iter().map(|id| {
        let data = kind.random_public_key_data(&mut rng, version).unwrap();
        if kind == KeyType::ML_DSA_65_ECDSA_P384 {
            assert_eq!(data.len(), 2001);
        }
        IdentityPublicKeyV0 {
            id,
            key_type: kind,
            data: data.into(),
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            contract_bounds: None,
            read_only: false,
            disabled_at: (!enabled.contains(&id)).then_some(1_200_000_000),
        }
        .into()
    }));
    let id = identity.id().to_buffer();
    drive
        .add_new_identity(identity, true, &BlockInfo::default(), true, None, version)
        .unwrap();
    id
}

fn read(
    drive: &Drive,
    id: [u8; 32],
    version: &PlatformVersion,
) -> (WithdrawalDestinationKey, FeeResult) {
    drive
        .fetch_withdrawal_destination_key(id, &BlockInfo::default().epoch, None, version)
        .unwrap()
}

#[derive(Debug, PartialEq)]
enum Answer {
    Pay(u32),
    Disabled(u32),
    Missing,
    OverLimit,
}

fn answer(key: WithdrawalDestinationKey) -> Answer {
    match key {
        Key(key) => Answer::Pay(key.id()),
        Disabled(id) => Answer::Disabled(id),
        NoTransferKey => Answer::Missing,
        TooManyTransferKeys => Answer::OverLimit,
    }
}

#[test]
fn should_resolve_the_window_numeric_order_and_limit_on_both_versions() {
    let max = limit();
    let drive = setup_drive_with_initial_state_structure(None);
    let last = max - 1;
    // Keep 256 outside the legacy window even if the limit is reduced.
    let past: Vec<_> = (256 - max..=256).collect();
    for (seed, (ids, enabled, old, new)) in [
        ((0..=6).collect(), vec![1], Answer::Pay(1), Answer::Pay(1)),
        (
            (0..=7).collect(),
            vec![1],
            Answer::Disabled(7),
            Answer::Pay(1),
        ),
        (
            (0..=7).collect(),
            vec![0],
            Answer::Disabled(7),
            Answer::Pay(0),
        ),
        (
            (249..=256).collect(),
            vec![256],
            Answer::Disabled(255),
            Answer::Pay(256),
        ),
        (
            vec![255, 256],
            vec![255, 256],
            Answer::Pay(255),
            Answer::Pay(256),
        ),
        (
            vec![255, 256],
            vec![256],
            Answer::Pay(256),
            Answer::Pay(256),
        ),
        (
            (0..max).collect(),
            vec![last],
            Answer::Pay(last),
            Answer::Pay(last),
        ),
        (
            past.clone(),
            vec![256],
            Answer::Disabled(255),
            Answer::OverLimit,
        ),
        (past, vec![255], Answer::Pay(255), Answer::OverLimit),
        (
            (0..max).collect(),
            vec![0],
            Answer::Disabled(last),
            Answer::Pay(0),
        ),
        (
            (0..=max).collect(),
            vec![0],
            Answer::Disabled(max.min(255)),
            Answer::OverLimit,
        ),
        (
            (0..max).collect(),
            vec![3, 9, last],
            Answer::Pay(last),
            Answer::Pay(last),
        ),
        (
            (0..=3).collect(),
            vec![],
            Answer::Disabled(3),
            Answer::Disabled(3),
        ),
        (
            vec![255, 256],
            vec![],
            Answer::Disabled(255),
            Answer::Disabled(256),
        ),
        (vec![], vec![], Answer::Missing, Answer::Missing),
    ]
    .into_iter()
    .enumerate()
    {
        let id = insert(&drive, seed as u64, ids, &enabled, KeyType::ECDSA_HASH160);
        let (key, fee) = read(&drive, id, PlatformVersion::get(15).unwrap());
        assert_eq!(answer(key), old);
        assert_eq!(fee, FeeResult::default());
        assert_eq!(answer(read(&drive, id, PlatformVersion::latest()).0), new);
    }
}

#[test]
fn should_charge_only_the_processing_of_the_read_from_protocol_16() {
    let drive = setup_drive_with_initial_state_structure(None);
    let [one, many] = [1, limit()].map(|n| {
        let id = insert(&drive, n.into(), 0..n, &[0], KeyType::ECDSA_HASH160);
        assert_eq!(
            read(&drive, id, PlatformVersion::get(15).unwrap()).1,
            FeeResult::default()
        );
        let fee = read(&drive, id, PlatformVersion::latest()).1;
        assert_eq!(fee.storage_fee, 0);
        fee.processing_fee
    });
    assert!(many > one && one > 0);
}

#[test]
fn should_preserve_every_legacy_payment_with_ids_up_to_255() {
    let drive = setup_drive_with_initial_state_structure(None);
    let mut rng = StdRng::seed_from_u64(929);
    for seed in 0..200 {
        let count = rng.gen_range(1..=limit().min(40));
        let ids: Vec<_> = (0..count).map(|_| rng.gen_range(0..=255)).collect();
        let enabled: Vec<_> = ids.iter().copied().filter(|_| rng.gen()).collect();
        let id = insert(&drive, seed, ids, &enabled, KeyType::ECDSA_HASH160);
        let (old, _) = read(&drive, id, PlatformVersion::get(15).unwrap());
        if matches!(old, Key(_)) {
            assert_eq!(read(&drive, id, PlatformVersion::latest()).0, old);
        }
    }
}

#[test]
fn should_bound_the_read_at_and_one_key_past_the_limit_with_the_largest_keys() {
    let version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(None);
    let max = limit();
    let [at, past] = [max, max + 1].map(|n| {
        let id = insert(&drive, n.into(), 0..n, &[], KeyType::ML_DSA_65_ECDSA_P384);
        let (key, fee) = read(&drive, id, version);
        assert_eq!(
            key,
            if n == max {
                Disabled(max - 1)
            } else {
                TooManyTransferKeys
            }
        );
        assert_eq!(fee.storage_fee, 0);
        assert!(
            fee.processing_fee
                >= u64::from(n) * 2001 * version.fee_version.storage.storage_load_credit_per_byte
        );
        assert!(
            fee.processing_fee
                < version
                    .fee_version
                    .state_transition_min_fees
                    .credit_withdrawal
        );
        fee.processing_fee
    });
    let expected = match max {
        256 => [26_397_880, 26_495_320],
        64 => [6_598_680, 6_695_920],
        _ => panic!("measure the fee for the new withdrawal limit"),
    };
    assert_eq!([at, past], expected);
}

#[test]
#[ignore = "release timing of the largest withdrawal reads"]
fn measure_the_worst_case_transfer_key_read() {
    let drive = setup_drive_with_initial_state_structure(None);
    let max = limit();
    for n in [max, max + 1] {
        let id = insert(&drive, n.into(), 0..n, &[], KeyType::ML_DSA_65_ECDSA_P384);
        let run = || read(&drive, id, PlatformVersion::latest());
        let (expected, fee) = run();
        assert_eq!(
            expected,
            if n == max {
                Disabled(max - 1)
            } else {
                TooManyTransferKeys
            }
        );
        let mut times = Vec::new();
        for _ in 0..100 {
            let start = Instant::now();
            let (key, _) = run();
            times.push(start.elapsed());
            assert_eq!(key, expected);
        }
        times.sort_unstable();
        println!(
            "Drive n={n} fee={} median={:?} max={:?}",
            fee.processing_fee,
            (times[49] + times[50]) / 2,
            times[99]
        );
    }
}
