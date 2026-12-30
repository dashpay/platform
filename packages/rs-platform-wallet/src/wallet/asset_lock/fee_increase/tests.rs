use dashcore::{OutPoint, Txid};
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use dpp::platform_value::Bytes32;
use dpp::prelude::AssetLockProof;
use dpp::state_transition::identity_create_transition::v0::IdentityCreateTransitionV0;
use dpp::util::hash::hash_double;
use dpp::version::PlatformVersion;

use super::*;

fn registration(user_fee_increase: UserFeeIncrease) -> StateTransition {
    IdentityCreateTransitionV0 {
        asset_lock_proof: AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: 42,
            out_point: OutPoint::new(Txid::from_byte_array([7; 32]), 0),
        }),
        user_fee_increase,
        ..Default::default()
    }
    .into()
}

/// A lock that was charged for `failed`, as Platform tags them.
fn lock_charged_for(failed: impl IntoIterator<Item = StateTransition>) -> AssetLockValue {
    let tags = failed
        .into_iter()
        .map(|transition| Bytes32::new(hash_double(transition.signable_bytes().unwrap())))
        .collect();
    AssetLockValue::new(100, Vec::new(), 40, tags, PlatformVersion::latest()).unwrap()
}

#[test]
fn should_take_the_lowest_fee_increase_the_lock_was_not_charged_for() {
    let unused =
        |lock: &AssetLockValue, lowest| unused_fee_increase(registration(0), lock, lowest).unwrap();

    assert_eq!(unused(&lock_charged_for([]), 0), Some(0));
    assert_eq!(unused(&lock_charged_for([]), 9), Some(9));
    let charged = lock_charged_for([registration(0), registration(1), registration(3)]);
    assert_eq!(unused(&charged, 0), Some(2));
    assert_eq!(unused(&charged, 3), Some(4));

    let last = lock_charged_for([registration(UserFeeIncrease::MAX)]);
    assert_eq!(
        unused(&last, UserFeeIncrease::MAX - 1),
        Some(UserFeeIncrease::MAX - 1)
    );
    assert_eq!(unused(&last, UserFeeIncrease::MAX), None);
}

/// The candidate is not signed yet, and Platform tagged a signed transition.
#[test]
fn should_find_the_tag_of_a_signed_transition_with_an_unsigned_one() {
    let mut signed = registration(0);
    signed.set_signature(vec![5; 65].into());

    let next = unused_fee_increase(registration(0), &lock_charged_for([signed]), 0).unwrap();

    assert_eq!(next, Some(1));
}
