use super::*;
use crate::util::hash::hash_double;
use platform_value::Bytes32;

fn fixture(name: &str) -> StateTransition {
    every_kind_and_generation()
        .into_iter()
        .find_map(|(label, st)| (label == name).then_some(st))
        .unwrap()
}

/// `st` as it goes on the wire in each form.
fn legacy_and_split(st: &StateTransition) -> [RawStateTransition; 2] {
    [
        RawStateTransition {
            transaction: st.serialize_to_bytes().unwrap(),
            witness: None,
        },
        RawStateTransition::split(st, None, PlatformVersion::latest()).unwrap(),
    ]
}

fn tag(raw: &RawStateTransition) -> Option<Bytes32> {
    raw.asset_lock_usage_tag(PlatformVersion::latest()).unwrap()
}

#[test]
fn should_tag_an_identity_create_by_its_signable_bytes_or_its_signed_part() {
    let st = fixture("IdentityCreate V0");
    let [legacy, split] = legacy_and_split(&st);
    let of_legacy = Bytes32::new(hash_double(st.signable_bytes().unwrap()));
    // The split transaction without its witness hash.
    let signed_part = [&split.transaction[..2], &split.transaction[34..]].concat();
    let of_split = Bytes32::new(hash_double(signed_part));

    assert_eq!(tag(&legacy), Some(of_legacy));
    assert_eq!(tag(&split), Some(of_split));
    assert_ne!(of_legacy, of_split);
}

#[test]
fn should_keep_the_tag_when_only_signatures_change_or_the_witness_is_pruned() {
    let st = fixture("IdentityCreate V0");
    let mut signed_again = st.clone();
    signed_again.set_signature(vec![0xb2; 65].into());
    let StateTransition::IdentityCreate(IdentityCreateTransition::V0(create)) = &mut signed_again
    else {
        unreachable!()
    };
    create.public_keys[0].set_signature(vec![0xc3; 65].into());

    for (raw, again) in legacy_and_split(&st)
        .iter()
        .zip(legacy_and_split(&signed_again))
    {
        assert_ne!(*raw, again);
        assert_eq!(tag(raw), tag(&again));
    }

    let [_, complete] = legacy_and_split(&st);
    let pruned = RawStateTransition {
        witness: None,
        ..complete.clone()
    };
    assert_eq!(tag(&pruned), tag(&complete));
}

#[test]
fn should_change_the_tag_with_the_user_fee_increase() {
    let st = fixture("IdentityCreate V0");
    let mut raised = st.clone();
    raised.set_user_fee_increase(st.user_fee_increase() + 1);

    for (raw, raised) in legacy_and_split(&st).iter().zip(legacy_and_split(&raised)) {
        assert_ne!(tag(raw), tag(&raised));
    }
}

#[test]
fn should_give_no_tag_for_any_other_transition() {
    for st in [transfer(), fixture("IdentityTopUp V0")] {
        for raw in legacy_and_split(&st) {
            assert_eq!(tag(&raw), None);
        }
    }
}
