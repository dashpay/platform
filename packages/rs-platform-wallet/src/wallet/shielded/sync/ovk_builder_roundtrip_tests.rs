//! Round-trip: Type 15 Shield bundle OVK-recovers under sender's OVK and builds live activity entry.

use dash_sdk::platform::shielded::try_recover_outgoing_note;
use grovedb_commitment_tree::ExtractedNoteCommitment;

use super::super::activity::{ShieldedActivityKind, ShieldedDirection};
use super::super::activity_recorder::{build_pending_entry, visible_output_cmxs, LiveEntryParams};
use super::super::store::{
    InMemoryShieldedStore, ShieldedOutgoingNote, ShieldedStore, SubwalletId,
};
use super::super::test_kit::test_keys;
use super::shield_decrypt_tests::{action_to_wire, build_test_shield_actions};

#[tokio::test]
async fn shield_built_note_ovk_recovers_persists_and_builds_live_activity() {
    let keys = test_keys(0x42, 0);
    let other = test_keys(0x99, 0);
    let amount = 200_000_000_000u64;
    let mut memo = [0u8; 36];
    memo[..12].copy_from_slice(b"sent-history");

    let actions = build_test_shield_actions(
        keys.default_address,
        amount,
        memo,
        keys.outgoing_viewing_key.clone(),
    )
    .await;

    let recovered: Vec<_> = actions
        .iter()
        .filter_map(|a| try_recover_outgoing_note(&keys.outgoing_viewing_key, &action_to_wire(a)))
        .collect();
    assert_eq!(recovered.len(), 1);
    let (note, addr, rec_memo) = &recovered[0];
    assert_eq!(note.value().inner(), amount);
    assert_eq!(
        addr.to_raw_address_bytes(),
        keys.default_address.to_raw_address_bytes()
    );
    assert_eq!(&rec_memo[..], &memo[..]);

    let mut store = InMemoryShieldedStore::new();
    let id = SubwalletId::new([0x01; 32], 0);
    let outgoing = ShieldedOutgoingNote {
        cmx: ExtractedNoteCommitment::from(note.commitment()).to_bytes(),
        recipient: addr.to_raw_address_bytes().to_vec(),
        value: note.value().inner(),
        memo: rec_memo.to_vec(),
        block_height: 42,
    };
    assert!(store.record_outgoing_note(id, &outgoing).unwrap());
    let stored = store.get_outgoing_notes(id).unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].value, amount);
    assert_eq!(stored[0].memo.as_slice(), &memo[..]);

    assert_eq!(
        actions
            .iter()
            .filter_map(|a| try_recover_outgoing_note(
                &other.outgoing_viewing_key,
                &action_to_wire(a)
            ))
            .count(),
        0
    );

    let views = keys.viewing_keys();
    assert!(!visible_output_cmxs(&actions, &views).is_empty());
    let entry = build_pending_entry(
        &views,
        LiveEntryParams {
            kind: ShieldedActivityKind::Shield,
            direction: ShieldedDirection::In,
            amount,
            fee: None,
            counterparty: None,
            memo: None,
            actions: &actions,
            spent_notes: &[],
        },
    );
    assert!(entry.is_some());
}
