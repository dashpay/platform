//! Round-trip: Type 15 Shield bundle built by `build_shield_transition` decrypts under IVK
//! and recovers under sender OVK.

use std::collections::BTreeMap;

use dash_sdk::platform::shielded::{try_decrypt_note, try_recover_outgoing_note};
use dpp::address_funds::{
    AddressFundsFeeStrategyStep, AddressWitness, OrchardAddress, PlatformAddress,
};
use dpp::identity::signer::Signer;
use dpp::platform_value::BinaryData;
use dpp::shielded::builder::build_shield_transition;
use dpp::shielded::SerializedAction;
use dpp::state_transition::shield_transition::ShieldTransition;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use drive_proof_verifier::types::ShieldedEncryptedNote;
use grovedb_commitment_tree::{OutgoingViewingKey, PaymentAddress};

use super::super::prover::CachedOrchardProver;
use super::super::test_kit::test_keys;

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

pub(super) async fn build_test_shield_actions(
    recipient: PaymentAddress,
    amount: u64,
    memo: [u8; 36],
    ovk: OutgoingViewingKey,
) -> Vec<SerializedAction> {
    let recipient =
        OrchardAddress::from_raw_bytes(&recipient.to_raw_address_bytes()).expect("OrchardAddress");
    let inputs = BTreeMap::from([(
        PlatformAddress::P2pkh([0xAB; 20]),
        (0u32, 500_000_000_000u64),
    )]);
    let prover = CachedOrchardProver::new();
    let st = build_shield_transition(
        &recipient,
        amount,
        inputs,
        vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
        &DummySigner,
        0,
        &&prover,
        memo,
        Some(ovk),
        PlatformVersion::latest(),
    )
    .await
    .expect("shield transition build succeeds");
    let StateTransition::Shield(ShieldTransition::V0(v0)) = st else {
        panic!("expected Shield V0");
    };
    v0.actions
}

pub(super) fn action_to_wire(a: &SerializedAction) -> ShieldedEncryptedNote {
    ShieldedEncryptedNote {
        cmx: a.cmx.to_vec(),
        nullifier: a.nullifier.to_vec(),
        cv_net: a.cv_net.to_vec(),
        encrypted_note: a.encrypted_note.clone(),
    }
}

#[tokio::test]
async fn shield_built_note_is_trial_decryptable_by_own_ivk() {
    let keys = test_keys(0x42, 0);
    let amount = 200_000_000_000u64;
    let actions = build_test_shield_actions(
        keys.default_address,
        amount,
        [0u8; 36],
        keys.outgoing_viewing_key.clone(),
    )
    .await;
    assert_eq!(actions.len(), 2);

    let ivk = keys.prepared_ivk();
    let decrypted: Vec<u64> = actions
        .iter()
        .filter_map(|a| try_decrypt_note(&ivk, &action_to_wire(a)).map(|(n, _)| n.value().inner()))
        .collect();
    assert_eq!(decrypted, vec![amount]);
}

#[tokio::test]
async fn shield_to_external_recipient_decrypts_for_recipient_and_recovers_for_sender() {
    let sender = test_keys(0x42, 0);
    let recipient = test_keys(0x77, 0);
    let amount = 150_000_000_000u64;
    let mut memo = [0u8; 36];
    memo[..4].copy_from_slice(&[1, 0, 0, 0]);
    memo[4..9].copy_from_slice(b"hello");

    let wires: Vec<_> = build_test_shield_actions(
        recipient.default_address,
        amount,
        memo,
        sender.outgoing_viewing_key.clone(),
    )
    .await
    .iter()
    .map(action_to_wire)
    .collect();

    let for_recipient: Vec<u64> = wires
        .iter()
        .filter_map(|w| {
            try_decrypt_note(&recipient.prepared_ivk(), w).map(|(n, _)| n.value().inner())
        })
        .collect();
    assert_eq!(for_recipient, vec![amount]);
    assert!(wires
        .iter()
        .all(|w| try_decrypt_note(&sender.prepared_ivk(), w).is_none()));

    let recovered: Vec<_> = wires
        .iter()
        .filter_map(|w| try_recover_outgoing_note(&sender.outgoing_viewing_key, w))
        .collect();
    assert_eq!(recovered.len(), 1);
    let (note, addr, rec_memo) = &recovered[0];
    assert_eq!(note.value().inner(), amount);
    assert_eq!(
        addr.to_raw_address_bytes(),
        recipient.default_address.to_raw_address_bytes()
    );
    assert_eq!(&rec_memo[..], &memo[..]);
}
