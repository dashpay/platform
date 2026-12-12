use dash_sdk::platform::shielded::try_recover_outgoing_note;
use drive_proof_verifier::types::ShieldedEncryptedNote;
use grovedb_commitment_tree::{
    ExtractedNoteCommitment, OutgoingViewingKey, PaymentAddress as Address,
};

use super::super::cancelled_scan_tests::encrypted_note_parts;
use super::super::store::{
    InMemoryShieldedStore, ShieldedOutgoingNote, ShieldedStore, SubwalletId,
};
use super::super::test_kit::test_keys;
use crate::changeset::ShieldedChangeSet;

/// Build a real Orchard output encrypted to `recipient` with `ovk` as a 216-byte wire note.
pub(super) fn make_outgoing_wire_note(
    recipient: Address,
    ovk: OutgoingViewingKey,
    value_credits: u64,
    memo: [u8; 36],
) -> ShieldedEncryptedNote {
    let wire = encrypted_note_parts(recipient, value_credits, Some(ovk), memo).0;
    assert_eq!(wire.encrypted_note.len(), 216);
    wire
}

#[test]
fn sent_note_round_trips_through_ovk_recovery_and_is_idempotent() {
    let sender = test_keys(0x42, 0);
    let other = test_keys(0x99, 0);
    let rcpt = sender.address_at(7);
    let mut memo = [0u8; 36];
    memo[..5].copy_from_slice(b"hello");

    let wire = make_outgoing_wire_note(rcpt, sender.outgoing_viewing_key.clone(), 123_456, memo);
    let (note, got_rcpt, got_memo) =
        try_recover_outgoing_note(&sender.outgoing_viewing_key, &wire).expect("own OVK recovers");
    assert_eq!(note.value().inner(), 123_456);
    assert_eq!(got_rcpt.to_raw_address_bytes(), rcpt.to_raw_address_bytes());
    assert_eq!(&got_memo[..], &memo[..]);

    let mut store = InMemoryShieldedStore::new();
    let id = SubwalletId::new([0x01; 32], 0);
    let mut changeset = ShieldedChangeSet::default();
    let outgoing = ShieldedOutgoingNote {
        cmx: ExtractedNoteCommitment::from(note.commitment()).to_bytes(),
        recipient: got_rcpt.to_raw_address_bytes().to_vec(),
        value: note.value().inner(),
        memo: got_memo.to_vec(),
        block_height: 42,
    };
    assert!(store.record_outgoing_note(id, &outgoing).unwrap());
    assert!(
        !store.record_outgoing_note(id, &outgoing).unwrap(),
        "idempotent re-record"
    );
    changeset.record_outgoing_note(id, outgoing);

    let stored = store.get_outgoing_notes(id).unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!((stored[0].value, stored[0].block_height), (123_456, 42));
    assert_eq!(
        stored[0].recipient.as_slice(),
        &rcpt.to_raw_address_bytes()[..]
    );
    assert_eq!(stored[0].memo.as_slice(), &memo[..]);
    assert_eq!(changeset.outgoing_notes.get(&id).map(Vec::len), Some(1));

    let foreign = make_outgoing_wire_note(
        sender.address_at(0),
        other.outgoing_viewing_key.clone(),
        10_000,
        [0; 36],
    );
    assert!(try_recover_outgoing_note(&sender.outgoing_viewing_key, &foreign).is_none());
}
