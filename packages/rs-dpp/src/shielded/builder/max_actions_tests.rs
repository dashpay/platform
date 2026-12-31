use super::test_helpers::{test_orchard_address, test_spendable_note, TestProver};
use super::*;
use crate::address_funds::PlatformAddress;
use crate::identity::core_script::CoreScript;
use crate::serialization::PlatformSerializable;
use crate::shielded::max_shielded_actions_per_transition;
use crate::state_transition::StateTransition;
use crate::withdrawal::Pooling;
use grovedb_commitment_tree::{
    Anchor, ExtractedNoteCommitment, FullViewingKey, SpendAuthorizingKey, SpendingKey,
};
use platform_value::Identifier;
use platform_version::version::PlatformVersion;

const NOTE_VALUE: u64 = 100_000_000_000;

fn keys() -> (FullViewingKey, SpendAuthorizingKey) {
    let sk = SpendingKey::from_bytes([42u8; 32]).expect("valid spending key bytes");
    (FullViewingKey::from(&sk), SpendAuthorizingKey::from(&sk))
}

fn notes(count: usize) -> Vec<SpendableNote> {
    (0..count)
        .map(|_| test_spendable_note(NOTE_VALUE))
        .collect()
}

fn anchor() -> Anchor {
    let note = test_spendable_note(NOTE_VALUE);
    note.merkle_path
        .root(ExtractedNoteCommitment::from(note.note.commitment()))
}

fn size(st: &StateTransition) -> usize {
    st.serialize_to_bytes().expect("serialize").len()
}

/// The serialized size of each kind of shielded spend with `actions` spent notes (one action
/// per note) built on `pv`, keyed by kind.
fn spend_sizes(actions: usize, pv: &PlatformVersion) -> Vec<(&'static str, usize)> {
    let (fvk, ask) = keys();
    let addr = test_orchard_address();
    let (transfer, _) = build_shielded_transfer_transition(
        notes(actions),
        &addr,
        1_000,
        &addr,
        &fvk,
        &ask,
        anchor(),
        &TestProver,
        [0u8; 36],
        pv,
    )
    .expect("transfer");
    let (unshield, _) = build_unshield_transition(
        notes(actions),
        PlatformAddress::P2pkh([1u8; 20]),
        1_000,
        &addr,
        &fvk,
        &ask,
        anchor(),
        &TestProver,
        [0u8; 36],
        pv,
    )
    .expect("unshield");
    let (withdrawal, _) = build_shielded_withdrawal_transition(
        notes(actions),
        1_000_000,
        CoreScript::new_p2pkh([1u8; 20]),
        1,
        Pooling::Never,
        &addr,
        &fvk,
        &ask,
        anchor(),
        &TestProver,
        [0u8; 36],
        pv,
    )
    .expect("withdrawal");
    let (top_up, _) = build_identity_top_up_from_shielded_pool_transition(
        notes(actions),
        Identifier::new([3u8; 32]),
        1_000,
        &addr,
        &fvk,
        &ask,
        anchor(),
        &TestProver,
        [0u8; 36],
        pv,
    )
    .expect("top up");
    vec![
        ("transfer", size(&transfer)),
        ("unshield", size(&unshield)),
        ("withdrawal", size(&withdrawal)),
        ("identity top up", size(&top_up)),
    ]
}

/// Through protocol version 15 the size limit is the bound: the helper's action count fits
/// `max_state_transition_size` in real serializations of every shielded spend kind, and one
/// action more does not fit any of them.
#[test]
fn should_bound_the_actions_of_every_spend_kind_by_the_transition_size_limit_at_protocol_version_15(
) {
    let pv = PlatformVersion::get(15).expect("expected protocol version 15");
    let max_size = pv.system_limits.max_state_transition_size as usize;
    let bound = usize::from(max_shielded_actions_per_transition(pv));
    assert_eq!(bound, 6);

    for (kind, bytes) in spend_sizes(bound, pv) {
        assert!(
            bytes <= max_size,
            "{kind}: {bound} actions serialize to {bytes} B, over the {max_size} B limit"
        );
    }
    for (kind, bytes) in spend_sizes(bound + 1, pv) {
        assert!(
            bytes > max_size,
            "{kind}: {} actions serialize to {bytes} B, which still fits the {max_size} B limit",
            bound + 1
        );
    }
}

/// From protocol version 16 the action cap is the bound: a spend of
/// `max_shielded_transition_actions` notes, which is the helper's count, serializes within
/// `max_state_transition_size` with room to spare, and within the size the helper's model
/// gives it.
#[test]
fn should_fit_a_spend_of_the_action_cap_in_the_transition_size_limit() {
    let pv = PlatformVersion::latest();
    let limits = &pv.system_limits;
    let max_size = limits.max_state_transition_size as usize;
    let bound = usize::from(max_shielded_actions_per_transition(pv));
    assert_eq!(bound, usize::from(limits.max_shielded_transition_actions));

    let (fvk, ask) = keys();
    let addr = test_orchard_address();
    let (transfer, _) = build_shielded_transfer_transition(
        notes(bound),
        &addr,
        1_000,
        &addr,
        &fvk,
        &ask,
        anchor(),
        &TestProver,
        [0u8; 36],
        pv,
    )
    .expect("transfer");
    let bytes = size(&transfer);
    let modelled = (limits.shielded_transition_fixed_wire_size
        + bound as u64 * limits.shielded_action_wire_size) as usize;
    assert!(
        bytes <= modelled && modelled <= max_size,
        "{bound} actions serialize to {bytes} B, modelled {modelled} B, limit {max_size} B"
    );
}
