//! Round-trip: a Type 15 Shield bundle built by the wallet's own
//! builder must be trial-decryptable by the same wallet's IVK.

use std::collections::BTreeMap;

use dash_sdk::platform::shielded::try_decrypt_note;
use dashcore::Network;
use dpp::address_funds::{
    AddressFundsFeeStrategyStep, AddressWitness, OrchardAddress, PlatformAddress,
};
use dpp::identity::signer::Signer;
use dpp::platform_value::BinaryData;
use dpp::shielded::builder::build_shield_transition;
use dpp::state_transition::shield_transition::ShieldTransition;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use drive_proof_verifier::types::ShieldedEncryptedNote;

use crate::wallet::shielded::keys::OrchardKeySet;
use crate::wallet::shielded::prover::CachedOrchardProver;

/// Fake transparent-side signer: the input witnesses are irrelevant
/// to note encryption (they sign the transparent inputs, not the
/// Orchard bundle), so a dummy 65-byte signature suffices.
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

#[tokio::test]
async fn shield_built_note_is_trial_decryptable_by_own_ivk() {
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
        [0u8; 36],
        Some(keys.outgoing_viewing_key.clone()),
        PlatformVersion::latest(),
    )
    .await
    .expect("shield transition build should succeed");

    let StateTransition::Shield(ShieldTransition::V0(v0)) = st else {
        panic!("expected a Shield state transition");
    };

    assert_eq!(v0.actions.len(), 2);

    let ivk = keys.prepared_ivk();
    let decrypted: Vec<u64> = v0
        .actions
        .iter()
        .filter_map(|a| {
            let wire = ShieldedEncryptedNote {
                cmx: a.cmx.to_vec(),
                nullifier: a.nullifier.to_vec(),
                cv_net: a.cv_net.to_vec(),
                encrypted_note: a.encrypted_note.clone(),
            };
            try_decrypt_note(&ivk, &wire).map(|(note, _addr)| note.value().inner())
        })
        .collect();

    assert_eq!(decrypted.len(), 1);
    assert_eq!(decrypted[0], amount);
}

#[tokio::test]
async fn shield_to_external_recipient_decrypts_for_recipient_and_recovers_for_sender() {
    use dash_sdk::platform::shielded::try_recover_outgoing_note;

    let sender_keys = OrchardKeySet::from_seed(&[0x42u8; 32], Network::Testnet, 0)
        .expect("ZIP-32 derivation from a fixed seed should succeed");
    let recipient_keys = OrchardKeySet::from_seed(&[0x77u8; 32], Network::Testnet, 0)
        .expect("ZIP-32 derivation from a fixed seed should succeed");

    let recipient_raw = recipient_keys.default_address.to_raw_address_bytes();
    let recipient = OrchardAddress::from_raw_bytes(&recipient_raw)
        .expect("recipient default address must convert to OrchardAddress");

    let amount: u64 = 150_000_000_000; // 1.5 DASH in credits
    let mut inputs = BTreeMap::new();
    inputs.insert(
        PlatformAddress::P2pkh([0xCD; 20]),
        (0u32, 500_000_000_000u64),
    );

    let mut memo = [0u8; 36];
    memo[..4].copy_from_slice(&[1, 0, 0, 0]);
    memo[4..9].copy_from_slice(b"hello");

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
        Some(sender_keys.outgoing_viewing_key.clone()),
        PlatformVersion::latest(),
    )
    .await
    .expect("shield transition build should succeed");

    let StateTransition::Shield(ShieldTransition::V0(v0)) = st else {
        panic!("expected a Shield state transition");
    };
    let wires: Vec<ShieldedEncryptedNote> = v0
        .actions
        .iter()
        .map(|a| ShieldedEncryptedNote {
            cmx: a.cmx.to_vec(),
            nullifier: a.nullifier.to_vec(),
            cv_net: a.cv_net.to_vec(),
            encrypted_note: a.encrypted_note.clone(),
        })
        .collect();

    let recipient_ivk = recipient_keys.prepared_ivk();
    let for_recipient: Vec<u64> = wires
        .iter()
        .filter_map(|w| try_decrypt_note(&recipient_ivk, w).map(|(note, _)| note.value().inner()))
        .collect();
    assert_eq!(for_recipient, vec![amount]);

    let sender_ivk = sender_keys.prepared_ivk();
    assert!(wires
        .iter()
        .all(|w| try_decrypt_note(&sender_ivk, w).is_none()));

    let recovered: Vec<_> = wires
        .iter()
        .filter_map(|w| try_recover_outgoing_note(&sender_keys.outgoing_viewing_key, w))
        .collect();
    assert_eq!(recovered.len(), 1);
    let (note, recovered_recipient, recovered_memo) = &recovered[0];
    assert_eq!(note.value().inner(), amount);
    assert_eq!(recovered_recipient.to_raw_address_bytes(), recipient_raw);
    assert_eq!(&recovered_memo[..], &memo[..]);
}
