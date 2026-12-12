//! Round-trip: a [`ShieldedMemo`] attached to a shielded output must
//! survive encryption and come back out of both client-side recovery
//! primitives — byte-for-byte, and back to its decoded text.

use dash_sdk::platform::shielded::{try_decrypt_note_with_memo, try_recover_outgoing_note};
use dashcore::Network;
use dpp::address_funds::{
    AddressFundsFeeStrategyStep, AddressWitness, OrchardAddress, PlatformAddress,
};
use dpp::identity::signer::Signer;
use dpp::platform_value::BinaryData;
use dpp::shielded::builder::build_shield_transition;
use dpp::shielded::ShieldedMemo;
use dpp::state_transition::shield_transition::ShieldTransition;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use drive_proof_verifier::types::ShieldedEncryptedNote;
use grovedb_commitment_tree::{
    DashMemo, Domain, ExtractedNoteCommitment, Note, NoteValue, Nullifier, OrchardDomain,
    OutgoingViewingKey, PaymentAddress as Address, RandomSeed, Rho, ValueCommitTrapdoor,
    ValueCommitment,
};
use rand::rngs::OsRng;
use rand::RngCore;
use std::collections::BTreeMap;

use crate::wallet::shielded::keys::OrchardKeySet;
use crate::wallet::shielded::prover::CachedOrchardProver;

type OrchardNoteEncryption = grovedb_commitment_tree::OrchardNoteEncryption<DashMemo>;

/// Fake transparent-side signer (see `shield_decrypt_tests::DummySigner`):
/// the input witnesses sign the transparent inputs, not the Orchard
/// bundle, so a dummy 65-byte signature suffices for note encryption.
#[derive(Debug)]
struct DummySigner;

#[async_trait::async_trait]
impl Signer<PlatformAddress> for DummySigner {
    async fn sign(
        &self,
        _key: &PlatformAddress,
        _data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        Ok(BinaryData::new(vec![0u8; 65]))
    }

    async fn sign_create_witness(
        &self,
        _key: &PlatformAddress,
        _data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Ok(AddressWitness::P2pkh {
            signature: BinaryData::new(vec![0u8; 65]),
        })
    }

    fn can_sign_with(&self, _key: &PlatformAddress) -> bool {
        true
    }
}

const MEMO_TEXT: &str = "thanks for lunch 🍕";

fn make_own_ovk_wire_note(
    recipient: Address,
    ovk: OutgoingViewingKey,
    value_credits: u64,
    memo: [u8; 36],
) -> ShieldedEncryptedNote {
    let mut rng = OsRng;

    let (nf, rho) = loop {
        let mut b = [0u8; 32];
        rng.fill_bytes(&mut b);
        if let (Some(nf), Some(rho)) = (
            Nullifier::from_bytes(&b).into_option(),
            Rho::from_bytes(&b).into_option(),
        ) {
            break (nf, rho);
        }
    };
    let rseed = loop {
        let mut b = [0u8; 32];
        rng.fill_bytes(&mut b);
        if let Some(rseed) = RandomSeed::from_bytes(b, &rho).into_option() {
            break rseed;
        }
    };
    let value = NoteValue::from_raw(value_credits);
    let note = Note::from_parts(recipient, value, rho, rseed)
        .into_option()
        .unwrap();
    let cmx = ExtractedNoteCommitment::from(note.commitment());

    let rcv = loop {
        let mut b = [0u8; 32];
        rng.fill_bytes(&mut b);
        if let Some(rcv) = ValueCommitTrapdoor::from_bytes(b).into_option() {
            break rcv;
        }
    };
    let cv = ValueCommitment::derive(value - NoteValue::from_raw(0), rcv);

    let ne = OrchardNoteEncryption::new(Some(ovk), note, memo);
    let epk = OrchardDomain::<DashMemo>::epk_bytes(ne.epk());
    let enc = ne.encrypt_note_plaintext();
    let out = ne.encrypt_outgoing_plaintext(&cv, &cmx, &mut rng);

    let mut encrypted_note = Vec::with_capacity(216);
    encrypted_note.extend_from_slice(&epk.0);
    encrypted_note.extend_from_slice(enc.as_ref());
    encrypted_note.extend_from_slice(&out);
    assert_eq!(encrypted_note.len(), 216);

    ShieldedEncryptedNote {
        cmx: cmx.to_bytes().to_vec(),
        nullifier: nf.to_bytes().to_vec(),
        cv_net: cv.to_bytes().to_vec(),
        encrypted_note,
    }
}

#[tokio::test]
async fn shield_memo_round_trips_through_ivk_decryption() {
    let memo_bytes = ShieldedMemo::text(MEMO_TEXT)
        .expect("memo must be within the 32-byte limit")
        .to_bytes();

    let seed = [0x42u8; 32];
    let keys = OrchardKeySet::from_seed(&seed, Network::Testnet, 0)
        .expect("ZIP-32 derivation from a fixed seed should succeed");

    let recipient = OrchardAddress::from_raw_bytes(&keys.default_address.to_raw_address_bytes())
        .expect("default address must convert to OrchardAddress");

    let amount: u64 = 200_000_000_000; // 2 DASH in credits
    let mut inputs = BTreeMap::new();
    inputs.insert(
        PlatformAddress::P2pkh([0xAB; 20]),
        (0u32, 500_000_000_000u64),
    );

    let prover = CachedOrchardProver::new();
    let st = build_shield_transition(
        &recipient,
        amount,
        inputs,
        vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
        &DummySigner,
        0,
        &&prover,
        memo_bytes,
        Some(keys.outgoing_viewing_key.clone()),
        PlatformVersion::latest(),
    )
    .await
    .expect("shield transition build should succeed");

    let StateTransition::Shield(ShieldTransition::V0(v0)) = st else {
        panic!("expected a Shield state transition");
    };

    let ivk = keys.prepared_ivk();
    let recovered: Vec<(u64, [u8; 36])> = v0
        .actions
        .iter()
        .filter_map(|a| {
            let wire = ShieldedEncryptedNote {
                cmx: a.cmx.to_vec(),
                nullifier: a.nullifier.to_vec(),
                cv_net: a.cv_net.to_vec(),
                encrypted_note: a.encrypted_note.clone(),
            };
            try_decrypt_note_with_memo(&ivk, &wire)
                .map(|(note, _addr, memo)| (note.value().inner(), memo))
        })
        .collect();

    assert_eq!(recovered.len(), 1);
    let (value, memo) = recovered[0];
    assert_eq!(value, amount);
    assert_eq!(memo, memo_bytes);
    assert_eq!(
        ShieldedMemo::from_bytes(&memo),
        ShieldedMemo::Text(MEMO_TEXT.to_string())
    );
}

#[test]
fn shield_memo_round_trips_through_ovk_recovery() {
    let memo_bytes = ShieldedMemo::text(MEMO_TEXT)
        .expect("memo must be within the 32-byte limit")
        .to_bytes();

    let sender = OrchardKeySet::from_seed(&[0x42u8; 32], Network::Testnet, 0)
        .expect("ZIP-32 derivation from a fixed seed should succeed");
    let recipient_addr = sender.address_at(7);
    let value = 123_456u64;

    let wire = make_own_ovk_wire_note(
        recipient_addr,
        sender.outgoing_viewing_key.clone(),
        value,
        memo_bytes,
    );

    let (note, _recipient, recovered_memo) =
        try_recover_outgoing_note(&sender.outgoing_viewing_key, &wire)
            .expect("the wallet's own OVK must recover the note it sent");
    assert_eq!(note.value().inner(), value);
    assert_eq!(recovered_memo, memo_bytes);
    assert_eq!(
        ShieldedMemo::from_bytes(&recovered_memo),
        ShieldedMemo::Text(MEMO_TEXT.to_string())
    );
}

#[test]
fn should_keep_identity_account_notes_and_ordinary_account_notes_apart() {
    use crate::wallet::shielded::shielded_identity_account_index;
    let seed = [0x67; 64];
    let identity_account = shielded_identity_account_index(0).unwrap();
    let identity = OrchardKeySet::from_seed(&seed, Network::Testnet, identity_account).unwrap();
    let restored = OrchardKeySet::from_seed(&seed, Network::Testnet, identity_account).unwrap();
    let ordinary = OrchardKeySet::from_seed(&seed, Network::Testnet, 0).unwrap();
    for recipient in [identity.default_address, identity.address_at(17)] {
        let wire = make_own_ovk_wire_note(
            recipient,
            identity.outgoing_viewing_key.clone(),
            123_456,
            [0; 36],
        );
        assert!(try_decrypt_note_with_memo(&restored.prepared_ivk(), &wire).is_some());
        assert!(try_decrypt_note_with_memo(&ordinary.prepared_ivk(), &wire).is_none());
    }
    let ordinary_wire = make_own_ovk_wire_note(
        ordinary.default_address,
        ordinary.outgoing_viewing_key.clone(),
        456_789,
        [0; 36],
    );
    assert!(try_decrypt_note_with_memo(&identity.prepared_ivk(), &ordinary_wire).is_none());
    assert!(try_recover_outgoing_note(&identity.outgoing_viewing_key, &ordinary_wire).is_none());
}
