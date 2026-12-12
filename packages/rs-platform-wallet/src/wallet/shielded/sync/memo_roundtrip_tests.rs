//! Round-trip: `ShieldedMemo` survives IVK full decryption, OVK recovery, and identity/ordinary separation.

use dash_sdk::platform::shielded::{try_decrypt_note_with_memo, try_recover_outgoing_note};
use dashcore::Network;
use dpp::shielded::ShieldedMemo;

use super::super::keys::OrchardKeySet;
use super::super::shielded_identity_account_index;
use super::super::test_kit::test_keys;
use super::ovk_recovery_tests::make_outgoing_wire_note;
use super::shield_decrypt_tests::{action_to_wire, build_test_shield_actions};

const MEMO_TEXT: &str = "thanks for lunch 🍕";

#[tokio::test]
async fn shield_memo_round_trips_through_ivk_and_ovk() {
    let memo_bytes = ShieldedMemo::text(MEMO_TEXT)
        .expect("<= 32 bytes")
        .to_bytes();
    let keys = test_keys(0x42, 0);
    let amount = 200_000_000_000u64;

    let actions = build_test_shield_actions(
        keys.default_address,
        amount,
        memo_bytes,
        keys.outgoing_viewing_key.clone(),
    )
    .await;
    let ivk = keys.prepared_ivk();
    let recovered: Vec<_> = actions
        .iter()
        .filter_map(|a| {
            try_decrypt_note_with_memo(&ivk, &action_to_wire(a))
                .map(|(n, _, m)| (n.value().inner(), m))
        })
        .collect();
    assert_eq!(recovered, vec![(amount, memo_bytes)]);
    assert_eq!(
        ShieldedMemo::from_bytes(&recovered[0].1),
        ShieldedMemo::Text(MEMO_TEXT.to_string())
    );

    let wire = make_outgoing_wire_note(
        keys.address_at(7),
        keys.outgoing_viewing_key.clone(),
        123_456,
        memo_bytes,
    );
    let (note, _, ovk_memo) =
        try_recover_outgoing_note(&keys.outgoing_viewing_key, &wire).expect("own OVK recovers");
    assert_eq!(note.value().inner(), 123_456);
    assert_eq!(ovk_memo, memo_bytes);
    assert_eq!(
        ShieldedMemo::from_bytes(&ovk_memo),
        ShieldedMemo::Text(MEMO_TEXT.to_string())
    );
}

#[test]
fn should_keep_identity_account_notes_and_ordinary_account_notes_apart() {
    let seed = [0x67; 64];
    let id_acct = shielded_identity_account_index(0).unwrap();
    let identity = OrchardKeySet::from_seed(&seed, Network::Testnet, id_acct).unwrap();
    let restored = OrchardKeySet::from_seed(&seed, Network::Testnet, id_acct).unwrap();
    let ordinary = OrchardKeySet::from_seed(&seed, Network::Testnet, 0).unwrap();

    for recipient in [identity.default_address, identity.address_at(17)] {
        let wire = make_outgoing_wire_note(
            recipient,
            identity.outgoing_viewing_key.clone(),
            123_456,
            [0; 36],
        );
        assert!(try_decrypt_note_with_memo(&restored.prepared_ivk(), &wire).is_some());
        assert!(try_decrypt_note_with_memo(&ordinary.prepared_ivk(), &wire).is_none());
    }
    let ord_wire = make_outgoing_wire_note(
        ordinary.default_address,
        ordinary.outgoing_viewing_key.clone(),
        456_789,
        [0; 36],
    );
    assert!(try_decrypt_note_with_memo(&identity.prepared_ivk(), &ord_wire).is_none());
    assert!(try_recover_outgoing_note(&identity.outgoing_viewing_key, &ord_wire).is_none());
}
