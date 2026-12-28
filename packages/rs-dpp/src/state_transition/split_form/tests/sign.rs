use super::*;
use crate::address_funds::{
    AddressKeySet, AddressKeySetKey, AddressPublicKey, AddressWitness, P2pqkhWitnessForm,
    P2pqshKeyWitness, PlatformAddress,
};
use crate::bls::native_bls::NativeBlsModule;
use crate::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;
use crate::identity::signer::Signer;
use crate::identity::state_transition::AssetLockProved;
use crate::identity::{IdentityPublicKey, Purpose, SecurityLevel};
use crate::prelude::AssetLockProof;
use crate::serialization::PlatformMessageSignable;
use crate::state_transition::address_funds_transfer_transition::json_convertible_tests as funds;
use crate::state_transition::identity_create_from_addresses_transition::accessors::IdentityCreateFromAddressesTransitionAccessorsV0;
use crate::state_transition::identity_create_from_shielded_pool_transition::IdentityCreateFromShieldedPoolTransition;
use crate::state_transition::identity_create_transition::json_convertible_tests as create;
use crate::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use crate::state_transition::split_form::bundle::bundles_mut;
use crate::state_transition::split_form::sign::{AddressInput, SplitSigning};
use crate::state_transition::StateTransitionWitnessSigned;
use crate::state_transition::{
    GetDataContractSecurityLevelRequirementFn, StateTransitionSigningOptions,
};
use crate::tests::fixtures::instant_asset_lock_proof_fixture;
use crate::tests::utils::high_s_twin;
use crate::util::hash::hash_double;
use crate::util::hash::ripemd160_sha256;
use crate::util::witness_signature::{self as strict, Secp256k1Signer};
use dashcore::{Network, PrivateKey, ScriptBuf};
use dashcore_crypto::ecdsa::{EcdsaPublicKey, EcdsaRecSignature, EcdsaSecretKey};
use platform_value::BinaryData;
use std::collections::BTreeMap;

fn key(ty: KeyType, private: &[u8]) -> IdentityPublicKey {
    IdentityPublicKeyV0 {
        id: 17,
        purpose: Purpose::TRANSFER,
        security_level: SecurityLevel::CRITICAL,
        key_type: ty,
        data: ty
            .public_key_data_from_private_key_slice(private, Network::Testnet)
            .unwrap()
            .into(),
        ..Default::default()
    }
    .into()
}

#[derive(Debug)]
struct Fixed(BinaryData);

#[async_trait::async_trait]
impl<K: Sync> Signer<K> for Fixed {
    async fn sign(&self, _: &K, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        Ok(self.0.clone())
    }

    async fn sign_create_witness(&self, _: &K, _: &[u8]) -> Result<AddressWitness, ProtocolError> {
        panic!("unexpected witness request")
    }

    fn can_sign_with(&self, _: &K) -> bool {
        true
    }
}

async fn external(
    st: &mut StateTransition,
    key: &IdentityPublicKey,
    sig: Vec<u8>,
) -> Result<(), ProtocolError> {
    st.sign_external_split(
        key,
        &Fixed(sig.into()),
        None::<GetDataContractSecurityLevelRequirementFn>,
        StateTransitionSigningOptions::default(),
        &TEST_PLATFORM_V8,
    )
    .await
}

fn negate_p384(sig: &mut [u8]) {
    let order = hex::decode(concat!(
        "ffffffffffffffffffffffffffffffffffffffffffffffff",
        "c7634d81f4372ddf581a0db248b0a77aecec196accc52973"
    ))
    .unwrap();
    let mut borrow = 0i16;
    for (s, n) in sig.iter_mut().rev().zip(order.into_iter().rev()) {
        let digit = i16::from(n) - i16::from(*s) - borrow;
        *s = digit.rem_euclid(256) as u8;
        borrow = i16::from(digit < 0);
    }
}

fn valid(key: &IdentityPublicKey, data: &[u8], sig: &[u8]) -> bool {
    let pk = key.data().as_slice();
    match key.key_type() {
        KeyType::ECDSA_SECP256K1 => {
            strict::verify_secp256k1(&hash_double(data), sig, Secp256k1Signer::PublicKey(pk))
                .is_ok()
        }
        KeyType::ECDSA_HASH160 => strict::verify_secp256k1(
            &hash_double(data),
            sig,
            Secp256k1Signer::PublicKeyHash(pk.try_into().unwrap()),
        )
        .is_ok(),
        KeyType::ECDSA_P384 => strict::verify_ecdsa_p384(data, sig, pk).is_ok(),
        KeyType::ML_DSA_65_ECDSA_P384 => {
            strict::verify_ml_dsa_65_ecdsa_p384(data, sig, pk, &[]).is_ok()
        }
        KeyType::ML_DSA_65_ECDSA_P384_HASH256 => {
            strict::verify_ml_dsa_65_ecdsa_p384_hash256(data, sig, pk).is_ok()
        }
        KeyType::BLS12_381 => strict::verify_bls(data, sig, pk).is_ok(),
        KeyType::ML_DSA_44 => strict::verify_ml_dsa_44(data, sig, pk, &[]).is_ok(),
        KeyType::ML_DSA_65 => strict::verify_ml_dsa_65(data, sig, pk, &[]).is_ok(),
        KeyType::ML_DSA_65_HASH256 => strict::verify_ml_dsa_65_hash256(data, sig, pk).is_ok(),
        KeyType::SLH_DSA_SHA2_128S => strict::verify_slh_dsa_sha2_128s(data, sig, pk, &[]).is_ok(),
        _ => panic!("not a signing key"),
    }
}

#[tokio::test]
async fn should_normalize_external_secp256k1_for_both_parities_and_encodings() {
    let mut parities = [false; 2];
    for seed in 1..=8 {
        let sk = [seed; 32];
        let pk = EcdsaSecretKey::from_bytes(&sk).unwrap().public_key();
        for compressed in [true, false] {
            let mut key = key(KeyType::ECDSA_SECP256K1, &sk);
            if !compressed {
                let IdentityPublicKey::V0(k) = &mut key else {
                    unreachable!()
                };
                k.data = pk.to_uncompressed().to_vec().into();
            }
            let mut st = transfer();
            st.set_signature_public_key_id(key.id());
            let data =
                slot_message(&split_signed_part(&st, &TEST_PLATFORM_V8).unwrap(), 0).unwrap();
            let mut low = dashcore::signer::sign(&data, &sk).unwrap().to_vec();
            parities[usize::from((low[0] - 31) & 1)] = true;
            if !compressed {
                low[0] -= 4;
            }
            let high = high_s_twin(&low);
            assert!(!valid(&key, &data, &high));
            let rec = EcdsaRecSignature::try_from(high.as_slice()).unwrap();
            assert_eq!(
                EcdsaPublicKey::recover(&hash_double(&data), &rec)
                    .unwrap()
                    .to_compressed(),
                pk.to_compressed()
            );
            for mut raw in [high, low.clone()] {
                if raw == low {
                    raw[0] = if compressed { raw[0] - 4 } else { raw[0] + 4 };
                }
                external(&mut st, &key, raw).await.unwrap();
                let normalized = st.signature().unwrap().as_slice();
                assert!(valid(&key, &data, normalized));
                assert_eq!(normalized, low);
            }
        }
        if parities == [true, true] {
            break;
        }
    }
    assert_eq!(parities, [true, true]);
}

#[tokio::test]
async fn should_normalize_external_p384() {
    external_p384(KeyType::ECDSA_P384, 48).await;
}

#[tokio::test]
async fn should_normalize_external_composite() {
    external_p384(KeyType::ML_DSA_65_ECDSA_P384, 80).await;
}

#[tokio::test]
async fn should_normalize_an_external_composite_behind_its_public_key() {
    external_p384(KeyType::ML_DSA_65_ECDSA_P384_HASH256, 80).await;
}

async fn external_p384(ty: KeyType, len: usize) {
    let sk = vec![7; len];
    let key = key(ty, &sk);
    let mut st = transfer();
    st.set_signature_public_key_id(key.id());
    let data = slot_message(&split_signed_part(&st, &TEST_PLATFORM_V8).unwrap(), 0).unwrap();
    let low = data
        .as_slice()
        .sign_by_private_key(&sk, ty, &NativeBlsModule)
        .unwrap();
    let mut high = low.clone();
    negate_p384(&mut high);
    assert!(!valid(&key, &data, &high));
    let original = st.clone();
    for invalid in [
        high[1..].to_vec(),
        vec![0; high.len()],
        vec![0xff; high.len()],
    ] {
        assert!(external(&mut st, &key, invalid).await.is_err());
        assert_eq!(st, original);
    }
    external(&mut st, &key, high).await.unwrap();
    let normalized = st.signature().unwrap().as_slice();
    assert!(valid(&key, &data, normalized));
    assert_eq!(normalized, low);
}

const FULL_KEYS: [(KeyType, usize); 7] = [
    (KeyType::ECDSA_SECP256K1, 32),
    (KeyType::BLS12_381, 32),
    (KeyType::ECDSA_P384, 48),
    (KeyType::ML_DSA_44, 32),
    (KeyType::ML_DSA_65, 32),
    (KeyType::SLH_DSA_SHA2_128S, 32),
    (KeyType::ML_DSA_65_ECDSA_P384, 80),
];

fn round_trip(mut raw: RawStateTransition) -> SplitStateTransitionV0 {
    let full = decoded(&raw);
    assert!(full.witness_present);
    raw.witness = None;
    let pruned = decoded(&raw);
    assert!(!pruned.witness_present);
    assert_eq!(pruned.slots, full.slots);
    assert_eq!(pruned.signed_part, full.signed_part);
    full
}

fn changed(data: &[u8]) -> Vec<u8> {
    let mut other = data.to_vec();
    // Change a byte of content after the envelope tags, form version and kind.
    other[5] ^= 1;
    other
}

fn sign_identity(
    st: &mut StateTransition,
    key: &IdentityPublicKey,
    sk: &[u8],
) -> Result<(), ProtocolError> {
    st.sign_by_private_key_split(
        key,
        sk,
        None::<GetDataContractSecurityLevelRequirementFn>,
        Default::default(),
        &TEST_PLATFORM_V8,
    )
}

#[tokio::test]
async fn should_sign_the_declared_identity_key_for_every_scheme() {
    for (ty, len) in FULL_KEYS.into_iter().chain([
        (KeyType::ECDSA_HASH160, 32),
        (KeyType::ML_DSA_65_HASH256, 32),
        (KeyType::ML_DSA_65_ECDSA_P384_HASH256, 80),
    ]) {
        let sk = vec![5; len];
        let key = key(ty, &sk);
        let mut st = transfer();
        sign_identity(&mut st, &key, &sk).unwrap();
        let raw = RawStateTransition::split(&st, Some(ty), &TEST_PLATFORM_V8).unwrap();
        let full = round_trip(raw);
        assert_eq!(
            full.slots,
            [SlotDeclaration::IdentityKey {
                signing_key_id: key.id()
            }]
        );
        let sig = full.transition.signature().unwrap().as_slice();
        let data = slot_message(&full.signed_part, 0).unwrap();
        assert!(valid(&key, &data, sig));
        assert!(!valid(&key, &changed(&data), sig));
        let mut remote = transfer();
        let signature = if ty == KeyType::ECDSA_HASH160 {
            let mut high = high_s_twin(sig);
            high[0] -= 4;
            high
        } else {
            sig.to_vec()
        };
        external(&mut remote, &key, signature).await.unwrap();
        assert_eq!(remote, st);
    }
}

#[tokio::test]
async fn should_leave_both_identity_fields_unchanged_on_error() {
    let mut st = transfer();
    let original = st.clone();
    let sk = [3; 32];
    let key = key(KeyType::ECDSA_SECP256K1, &sk);
    let mut candidate = st.clone();
    candidate.set_signature_public_key_id(key.id());
    let data = slot_message(
        &split_signed_part(&candidate, &TEST_PLATFORM_V8).unwrap(),
        0,
    )
    .unwrap();
    let sig = dashcore::signer::sign(&data, &sk).unwrap();
    let mut bad_header = sig;
    bad_header[0] = 35;
    for bad in [
        vec![],
        sig[..64].to_vec(),
        vec![0; 65],
        bad_header.to_vec(),
        vec![1; 66],
        dashcore::signer::sign(&data, &[9; 32]).unwrap().to_vec(),
    ] {
        assert!(external(&mut st, &key, bad).await.is_err());
        assert_eq!(st, original);
    }
    assert!(sign_identity(&mut st, &key, &[4; 32]).is_err());
    assert!(st
        .sign_by_private_key_split(
            &key,
            &sk,
            None::<GetDataContractSecurityLevelRequirementFn>,
            Default::default(),
            PlatformVersion::get(15).unwrap()
        )
        .is_err());
    assert_eq!(st, original);
    for ty in [
        KeyType::BIP13_SCRIPT_HASH,
        KeyType::EDDSA_25519_HASH160,
        KeyType::ML_KEM_768,
    ] {
        let mut unsupported = key.clone();
        let IdentityPublicKey::V0(k) = &mut unsupported else {
            unreachable!()
        };
        k.key_type = ty;
        assert!(matches!(
            external(&mut st, &unsupported, sig.to_vec()).await,
            Err(ProtocolError::InvalidSigningKeyTypeError(_))
        ));
        assert!(sign_identity(&mut st, &unsupported, &sk).is_err());
        assert_eq!(st, original);
    }
}

fn pk(sk: &[u8; 32]) -> [u8; 33] {
    EcdsaSecretKey::from_bytes(sk)
        .unwrap()
        .public_key()
        .to_compressed()
}

fn lock_proof() -> AssetLockProof {
    instant_asset_lock_proof_fixture(
        Some(PrivateKey::from_byte_array(&LOCK, Network::Testnet).unwrap()),
        None,
    )
}

const LOCK: [u8; 32] = [12; 32];

fn check_lock(full: &SplitStateTransitionV0) {
    let signature = full.transition.signature().unwrap().as_slice();
    let hash = ripemd160_sha256(&pk(&LOCK));
    let message = slot_message(&full.signed_part, 0).unwrap();
    for (data, ok) in [(&message, true), (&changed(&message), false)] {
        assert_eq!(
            strict::verify_secp256k1(
                &hash_double(data),
                signature,
                Secp256k1Signer::PublicKeyHash(&hash)
            )
            .is_ok(),
            ok
        );
    }
}

fn check_proofs(full: &SplitStateTransitionV0) {
    for (key_index, key) in full.transition.public_keys_in_creation().iter().enumerate() {
        if !key.key_type().is_unique_key_type() {
            assert!(key.signature().is_empty());
            continue;
        }
        let pk = IdentityPublicKey::from(key);
        let index = full
            .slots
            .iter()
            .position(|slot| *slot == SlotDeclaration::ProofOfPossession { key_index })
            .unwrap();
        let message = slot_message(&full.signed_part, index).unwrap();
        assert!(valid(&pk, &message, key.signature().as_slice()));
        assert!(!valid(&pk, &changed(&message), key.signature().as_slice()));
    }
}

#[tokio::test]
async fn should_sign_identity_creation_slots_in_either_order() {
    let mut create = create::fixture();
    create.set_asset_lock_proof(lock_proof()).unwrap();
    let IdentityCreateTransition::V0(c) = &mut create;
    for (i, (ty, len)) in FULL_KEYS.into_iter().enumerate() {
        let mut entry = IdentityPublicKeyInCreation::from(key(ty, &vec![i as u8 + 1; len]));
        entry.set_id(i as u32);
        c.public_keys.push(entry);
    }
    let mut st: StateTransition = create.into();
    let data = slot_message(&split_signed_part(&st, &TEST_PLATFORM_V8).unwrap(), 0).unwrap();
    let mut external = st.clone();
    let mut high = high_s_twin(&dashcore::signer::sign(&data, &LOCK).unwrap());
    let hash = ripemd160_sha256(&pk(&LOCK));
    assert!(strict::verify_secp256k1(
        &hash_double(&data),
        &high,
        Secp256k1Signer::PublicKeyHash(&hash)
    )
    .is_err());
    high[0] -= 4;
    assert!(st
        .sign_asset_lock_split(&[9; 32], &TEST_PLATFORM_V8)
        .is_err());
    assert!(st
        .sign_asset_lock_external_split(&hash, &Fixed(vec![1; 64].into()), &TEST_PLATFORM_V8)
        .await
        .is_err());
    assert_eq!(st, external);
    external
        .sign_asset_lock_external_split(&hash, &Fixed(high.into()), &TEST_PLATFORM_V8)
        .await
        .unwrap();
    let mut signing = SplitSigning::new(st, &TEST_PLATFORM_V8).unwrap();
    for (i, (ty, len)) in FULL_KEYS.into_iter().enumerate() {
        let sk = vec![i as u8 + 1; len];
        signing.sign_proof_of_possession(i, &sk).unwrap();
        let mut sig = slot_message(signing.signed_part(), i + 1)
            .unwrap()
            .as_slice()
            .sign_by_private_key(&sk, ty, &NativeBlsModule)
            .unwrap();
        match ty {
            KeyType::ECDSA_SECP256K1 => sig = high_s_twin(&sig),
            KeyType::ECDSA_P384 | KeyType::ML_DSA_65_ECDSA_P384 => negate_p384(&mut sig),
            _ => {}
        }
        external
            .sign_proof_of_possession_external_split(i, &Fixed(sig.into()), &TEST_PLATFORM_V8)
            .await
            .unwrap();
    }
    signing.sign_asset_lock(&LOCK).unwrap();
    let full = round_trip(signing.into_raw(&TEST_PLATFORM_V8).unwrap());
    assert_eq!(full.transition, external);
    assert_eq!(slot_message(&full.signed_part, 0).unwrap(), data);
    assert_eq!(full.slots.len(), FULL_KEYS.len() + 1);
    check_lock(&full);
    check_proofs(&full);
}

#[test]
fn should_refuse_keys_without_proof_slots_and_wrong_proof_keys() {
    let mut create = create::fixture();
    let IdentityCreateTransition::V0(c) = &mut create;
    for ty in [
        KeyType::ECDSA_HASH160,
        KeyType::BIP13_SCRIPT_HASH,
        KeyType::EDDSA_25519_HASH160,
        KeyType::ML_DSA_65_HASH256,
        KeyType::ECDSA_SECP256K1,
    ] {
        let mut entry = IdentityPublicKeyInCreation::from(key(KeyType::ECDSA_SECP256K1, &[3; 32]));
        entry.set_type(ty);
        entry.set_id(c.public_keys.len() as u32);
        c.public_keys.push(entry);
    }
    let mut st: StateTransition = create.into();
    let original = st.clone();
    for i in 0..=5 {
        let sk = if i == 4 { [4; 32] } else { [3; 32] };
        assert!(st
            .sign_proof_of_possession_split(i, &sk, &TEST_PLATFORM_V8)
            .is_err());
        assert_eq!(st, original);
    }
}

fn p2pkh(sk: &[u8; 32]) -> PlatformAddress {
    PlatformAddress::P2pkh(ripemd160_sha256(&pk(sk)))
}

fn multisig(m: u8, secrets: &[[u8; 32]]) -> (PlatformAddress, BinaryData) {
    let mut bytes = vec![0x50 + m];
    for sk in secrets {
        bytes.push(33);
        bytes.extend(pk(sk));
    }
    bytes.extend([0x50 + secrets.len() as u8, 0xae]);
    let hash = ScriptBuf::from_bytes(bytes.clone())
        .script_hash()
        .to_byte_array();
    (PlatformAddress::P2sh(hash), bytes.into())
}

fn spending<K>(inputs: &BTreeMap<PlatformAddress, AddressInput<K>>) -> StateTransition {
    let mut st = funds::fixture();
    st.set_inputs(inputs.keys().map(|a| (*a, (1, 1_000_000))).collect());
    st.set_witnesses(vec![]);
    st.into()
}

fn check_inputs(full: &SplitStateTransitionV0, stored: Option<&AddressPublicKey>) {
    let st = &full.transition;
    let positions = full
        .slots
        .iter()
        .enumerate()
        .filter(|(_, slot)| matches!(slot, SlotDeclaration::Address(_)));
    for ((index, _), (address, witness)) in
        positions.zip(st.inputs().unwrap().keys().zip(st.address_witnesses()))
    {
        let data = &slot_message(&full.signed_part, index).unwrap();
        address
            .verify_bytes_against_witness(witness, stored, data, &TEST_PLATFORM_V8)
            .unwrap();
        assert!(address
            .verify_bytes_against_witness(witness, stored, &changed(data), &TEST_PLATFORM_V8)
            .is_err());
        if let (PlatformAddress::P2pkh(hash), AddressWitness::P2pkh { signature }) =
            (address, witness)
        {
            strict::verify_secp256k1(
                &hash_double(data),
                signature.as_slice(),
                Secp256k1Signer::PublicKeyHash(hash),
            )
            .unwrap();
        }
    }
}

#[derive(Debug)]
struct Witnesses {
    data: Vec<u8>,
    entries: BTreeMap<PlatformAddress, AddressWitness>,
}

#[async_trait::async_trait]
impl Signer<PlatformAddress> for Witnesses {
    async fn sign(&self, _: &PlatformAddress, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        panic!("expected a witness request")
    }

    async fn sign_create_witness(
        &self,
        address: &PlatformAddress,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        let index = self
            .entries
            .keys()
            .position(|a| a == address)
            .ok_or_else(|| ProtocolError::ExternalSignerError("missing signer".into()))?;
        assert_eq!(data, slot_message(&self.data, index).unwrap());
        self.entries
            .get(address)
            .cloned()
            .ok_or_else(|| ProtocolError::ExternalSignerError("missing signer".into()))
    }

    fn can_sign_with(&self, address: &PlatformAddress) -> bool {
        self.entries.contains_key(address)
    }
}

fn high_address_signature(witness: &mut AddressWitness) {
    fn high(sig: &mut BinaryData) {
        *sig = high_s_twin(sig.as_slice()).into();
        sig.0[0] -= 4;
    }
    match witness {
        AddressWitness::P2pkh { signature } => high(signature),
        AddressWitness::P2sh { signatures, .. } => signatures.iter_mut().for_each(high),
        AddressWitness::P2pqkh { signature, .. }
        | AddressWitness::P2pqkhStoredKey { signature, .. } => negate_p384(&mut signature.0),
        AddressWitness::P2pqsh { keys, .. } => {
            for key in keys {
                if let P2pqshKeyWitness::Signature {
                    key_type: KeyType::ML_DSA_65_ECDSA_P384,
                    signature,
                    ..
                } = key
                {
                    negate_p384(&mut signature.0);
                }
            }
        }
    }
}

#[tokio::test]
async fn should_sign_mixed_address_inputs_and_normalize_every_external_witness() {
    let composite = KeyType::ML_DSA_65_ECDSA_P384;
    let ml = KeyType::ML_DSA_65;
    let k = [5; 32];
    let l = [6; 32];
    let (script, redeem_script) = multisig(2, &[k, l]);
    let mut local: BTreeMap<_, AddressInput<&[u8]>> = BTreeMap::from([
        (p2pkh(&k), AddressInput::P2pkh(k.as_slice())),
        (
            script,
            AddressInput::P2sh {
                redeem_script: redeem_script.clone(),
                signers: BTreeMap::from([(0, k.as_slice()), (1, l.as_slice())]),
                checks: None,
            },
        ),
    ]);
    let mut remote = BTreeMap::from([
        (p2pkh(&k), AddressInput::P2pkh(())),
        (
            script,
            AddressInput::P2sh {
                redeem_script,
                signers: BTreeMap::from([(0, ()), (1, ())]),
                checks: None,
            },
        ),
    ]);
    let sks = [[2; 80], [3; 80], [4; 80]];
    let mut stored = None;
    for (sk, form) in sks.iter().zip([
        P2pqkhWitnessForm::CarriesPublicKey,
        P2pqkhWitnessForm::UsesStoredPublicKey,
        P2pqkhWitnessForm::CarriesPublicKeyToStore,
    ]) {
        let key = AddressPublicKey::from_private_key(composite, sk).unwrap();
        if form == P2pqkhWitnessForm::UsesStoredPublicKey {
            stored = Some(key.clone());
        }
        local.insert(
            key.address(),
            AddressInput::P2pqkh {
                key: key.clone(),
                form,
                signer: sk,
            },
        );
        remote.insert(
            key.address(),
            AddressInput::P2pqkh {
                key,
                form,
                signer: (),
            },
        );
    }
    let keys = [
        (ml, &[7; 32][..]),
        (ml, &[8; 32][..]),
        (composite, &[9; 80][..]),
        (KeyType::SLH_DSA_SHA2_128S, &[10; 32][..]),
    ]
    .into_iter()
    .map(|(key_type, sk)| {
        let public = AddressKeySet::public_key_from_private_key(key_type, sk).unwrap();
        AddressKeySetKey {
            key_type,
            key_hash: AddressKeySet::key_hash(key_type, &public).unwrap(),
        }
    })
    .collect();
    let set = AddressKeySet::new(2, keys, &TEST_PLATFORM_V8).unwrap();
    let set_address = set.address();
    local.insert(
        set_address,
        AddressInput::P2pqsh {
            set: set.clone(),
            signers: BTreeMap::from([(1, &[8; 32][..]), (2, &[9; 80][..])]),
        },
    );
    remote.insert(
        set_address,
        AddressInput::P2pqsh {
            set,
            signers: BTreeMap::from([(1, ()), (2, ())]),
        },
    );

    let st = spending(&local);
    let original = st.clone();
    let signing = st
        .sign_address_inputs_split(&local, &TEST_PLATFORM_V8)
        .unwrap();
    let raw = split(&signing.into_transition().unwrap());
    let full = round_trip(raw.clone());
    check_inputs(&full, stored.as_ref());
    let mut kinds = full
        .slots
        .iter()
        .map(|slot| {
            let SlotDeclaration::Address(slot) = slot else {
                panic!()
            };
            if let AddressSlot::P2pqsh { signer_counts, .. } = slot {
                assert_eq!(
                    *signer_counts,
                    BTreeMap::from([(ml, 1), (composite, 1), (KeyType::SLH_DSA_SHA2_128S, 0)])
                );
            }
            slot.kind()
        })
        .collect::<Vec<_>>();
    kinds.sort();
    assert_eq!(kinds, [3, 4, 5, 6, 7, 8]);
    let mut entries = BTreeMap::new();
    for (index, (address, mut witness)) in local
        .keys()
        .zip(full.transition.address_witnesses().iter().cloned())
        .enumerate()
    {
        high_address_signature(&mut witness);
        assert!(address
            .verify_bytes_against_witness(
                &witness,
                stored.as_ref(),
                &slot_message(&full.signed_part, index).unwrap(),
                &TEST_PLATFORM_V8
            )
            .is_err());
        entries.insert(*address, witness);
    }
    let mut signer = Witnesses {
        data: full.signed_part,
        entries,
    };
    let signed = st
        .sign_address_inputs_external_split(&remote, &signer, &TEST_PLATFORM_V8)
        .await
        .unwrap();
    assert_eq!(signed.into_raw(&TEST_PLATFORM_V8).unwrap(), raw);
    // Fail after several valid inputs, once with a different subset and once at the signer.
    let AddressWitness::P2pqsh { keys, .. } = signer.entries.get_mut(&set_address).unwrap() else {
        panic!()
    };
    keys.swap(0, 1);
    assert!(st
        .sign_address_inputs_external_split(&remote, &signer, &TEST_PLATFORM_V8)
        .await
        .is_err());
    signer.entries.remove(&set_address);
    assert!(st
        .sign_address_inputs_external_split(&remote, &signer, &TEST_PLATFORM_V8)
        .await
        .is_err());
    assert_eq!(st, original);
}

#[test]
fn should_sign_minimal_or_explicit_script_bounds_and_refuse_repeated_keys() {
    let k = [1; 32];
    let l = [2; 32];
    let z = [3; 32];
    for (secrets, indices, checks, expected) in [
        ([k, l, z], [0, 1], None, Some(2)),
        ([k, l, z], [0, 1], Some(3), Some(3)),
        ([k, l, z], [1, 2], None, Some(3)),
        ([k, l, z], [1, 2], Some(2), None),
        ([k, l, z], [0, 1], Some(4), None),
        ([k, l, k], [0, 2], None, None),
        ([k, l, k], [1, 2], None, None),
        ([k, k, l], [0, 1], None, None),
    ] {
        let (address, redeem_script) = multisig(2, &secrets);
        let signers = indices
            .into_iter()
            .map(|i| (i, secrets[i].as_slice()))
            .collect();
        let inputs = BTreeMap::from([(
            address,
            AddressInput::P2sh {
                redeem_script,
                signers,
                checks,
            },
        )]);
        let st = spending(&inputs);
        let result = st.sign_address_inputs_split(&inputs, &TEST_PLATFORM_V8);
        let Some(checks) = expected else {
            assert!(matches!(
                result,
                Err(ProtocolError::PlatformSerializationError(_))
            ));
            continue;
        };
        let signed = result.unwrap();
        let message = signed.signed_part().to_vec();
        let full = round_trip(signed.into_raw(&TEST_PLATFORM_V8).unwrap());
        assert_eq!(
            full.slots,
            [SlotDeclaration::Address(AddressSlot::P2sh { checks })]
        );
        assert_eq!(full.signed_part, message);
        check_inputs(&full, None);
        if checks < 3 {
            assert!(st
                .sign_address_inputs_split(&inputs, &TEST_PLATFORM_V8)
                .unwrap()
                .into_transition()
                .is_err());
        }
    }
}

#[test]
fn should_combine_address_signatures_with_asset_locks_and_proofs() {
    let k = [10; 32];
    let l = [11; 32];
    let (address, redeem_script) = multisig(1, &[k, l]);
    let choices = BTreeMap::from([(
        address,
        AddressInput::P2sh {
            redeem_script,
            signers: BTreeMap::from([(0, k.as_slice())]),
            checks: None,
        },
    )]);
    let mut seen = Vec::new();
    for (_, mut st) in every_kind_and_generation() {
        let inputs = BTreeMap::from([(address, (1, 1_000_000))]);
        let kind = match &mut st {
            StateTransition::AddressCreditWithdrawal(st) => {
                st.set_inputs(inputs);
                11
            }
            StateTransition::IdentityTopUpFromAddresses(st) => {
                st.set_inputs(inputs);
                12
            }
            StateTransition::AddressFundingFromAssetLock(st) => {
                st.set_inputs(inputs);
                13
            }
            StateTransition::IdentityCreateFromAddresses(st) => {
                st.set_inputs(inputs);
                st.set_public_keys(vec![key(KeyType::ML_DSA_44, &l).into()]);
                14
            }
            _ => continue,
        };
        seen.push(kind);
        let mut signing = st
            .sign_address_inputs_split(&choices, &TEST_PLATFORM_V8)
            .unwrap();
        if kind == 13 {
            signing.sign_asset_lock(&LOCK).unwrap();
        }
        if kind == 14 {
            signing.sign_proof_of_possession(0, &l).unwrap();
        }
        let full = round_trip(signing.into_raw(&TEST_PLATFORM_V8).unwrap());
        assert_eq!(
            full.slots.last(),
            Some(&SlotDeclaration::Address(AddressSlot::P2sh { checks: 1 }))
        );
        check_inputs(&full, None);
        if kind == 13 {
            check_lock(&full);
        }
        if kind == 14 {
            check_proofs(&full);
        }
    }
    seen.sort();
    assert_eq!(seen, [11, 12, 13, 14]);
}

#[test]
fn should_bind_proofs_to_the_updating_identity_key_id() {
    let mut st = every_kind_and_generation()
        .into_iter()
        .find(|(name, _)| *name == "IdentityUpdate V0")
        .unwrap()
        .1;
    let StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(update)) = &mut st else {
        panic!()
    };
    let sk = [7; 32];
    update.add_public_keys = vec![key(KeyType::ML_DSA_65, &sk).into()];
    let mut master = key(KeyType::ECDSA_SECP256K1, &LOCK);
    let IdentityPublicKey::V0(k) = &mut master else {
        panic!()
    };
    k.purpose = Purpose::AUTHENTICATION;
    k.security_level = SecurityLevel::MASTER;
    k.id = 0;
    sign_identity(&mut st, &master, &LOCK).unwrap();
    st.sign_proof_of_possession_split(0, &sk, &TEST_PLATFORM_V8)
        .unwrap();
    let full = round_trip(split(&st));
    check_proofs(&full);
    assert!(valid(
        &master,
        &slot_message(&full.signed_part, 0).unwrap(),
        full.transition.signature().unwrap().as_slice()
    ));
    st.set_signature_public_key_id(1);
    let changed = split_signed_part(&st, &TEST_PLATFORM_V8).unwrap();
    let pop = &st.public_keys_in_creation()[0];
    assert!(!valid(
        &IdentityPublicKey::from(pop),
        &slot_message(&changed, 1).unwrap(),
        pop.signature().as_slice()
    ));
}

#[test]
fn should_sign_non_bundle_slots_alongside_proof_hashes_and_on_top_up() {
    let mut seen = Vec::new();
    for (_, mut st) in every_kind_and_generation() {
        let sk = [4; 32];
        let signer = key(KeyType::ECDSA_SECP256K1, &sk);
        let kind = match &mut st {
            StateTransition::IdentityTopUp(st) => {
                st.set_asset_lock_proof(lock_proof()).unwrap();
                4
            }
            StateTransition::ShieldFromAssetLock(st) => {
                st.set_asset_lock_proof(lock_proof()).unwrap();
                18
            }
            StateTransition::IdentityCreateFromShieldedPool(
                IdentityCreateFromShieldedPoolTransition::V0(st),
            ) => {
                st.public_keys = vec![IdentityPublicKeyInCreation::from(&signer)];
                20
            }
            StateTransition::ShieldFromIdentity(_) => 21,
            _ => continue,
        };
        seen.push(kind);
        for bundle in bundles_mut(&mut st) {
            *bundle.proof = shielded::proof(bundle.actions.len(), 0x54);
        }
        match kind {
            4 | 18 => st.sign_asset_lock_split(&LOCK, &TEST_PLATFORM_V8).unwrap(),
            20 => st
                .sign_proof_of_possession_split(0, &sk, &TEST_PLATFORM_V8)
                .unwrap(),
            21 => sign_identity(&mut st, &signer, &sk).unwrap(),
            _ => unreachable!(),
        }
        let full = round_trip(split(&st));
        match kind {
            4 | 18 => check_lock(&full),
            20 => check_proofs(&full),
            21 => assert!(valid(
                &signer,
                &slot_message(&full.signed_part, 0).unwrap(),
                st.signature().unwrap().as_slice()
            )),
            _ => unreachable!(),
        }
        if kind != 4 {
            for bundle in bundles_mut(&mut st) {
                bundle.proof[0] ^= 1;
            }
            let other = split_signed_part(&st, &TEST_PLATFORM_V8).unwrap();
            let (key, signature) = match kind {
                18 => (key(KeyType::ECDSA_HASH160, &LOCK), st.signature().unwrap()),
                20 => (signer, st.public_keys_in_creation()[0].signature()),
                _ => (signer, st.signature().unwrap()),
            };
            assert!(!valid(
                &key,
                &slot_message(&other, 0).unwrap(),
                signature.as_slice()
            ));
        }
    }
    seen.sort();
    assert_eq!(seen, [4, 18, 18, 20, 21]);
}

#[test]
fn should_bind_the_same_key_to_separate_asset_lock_and_possession_slots() {
    let mut create = create::fixture();
    create.set_asset_lock_proof(lock_proof()).unwrap();
    let IdentityCreateTransition::V0(c) = &mut create;
    c.public_keys = vec![key(KeyType::ECDSA_SECP256K1, &LOCK).into()];
    let mut signing = SplitSigning::new(create.into(), &TEST_PLATFORM_V8).unwrap();
    signing.sign_asset_lock(&LOCK).unwrap();
    signing.sign_proof_of_possession(0, &LOCK).unwrap();
    let full = round_trip(signing.into_raw(&TEST_PLATFORM_V8).unwrap());
    let lock = full.transition.signature().unwrap().as_slice();
    let proof = full.transition.public_keys_in_creation()[0]
        .signature()
        .as_slice();
    let hash = ripemd160_sha256(&pk(&LOCK));
    for (index, signature) in [lock, proof].into_iter().enumerate() {
        for candidate in [lock, proof] {
            let valid = if index == 0 {
                verify_asset_lock_key_entry(&full.signed_part, &hash, candidate)
            } else {
                verify_proof_of_possession_entry(
                    &full.signed_part,
                    index,
                    KeyType::ECDSA_SECP256K1,
                    &pk(&LOCK),
                    candidate,
                )
            };
            assert_eq!(valid.is_ok(), candidate == signature);
        }
    }
    assert_ne!(lock, proof);
}

#[test]
fn should_refuse_copying_a_signature_between_p2pkh_and_two_scripts_sharing_a_key() {
    let mut inputs: BTreeMap<_, _> = [1, 2]
        .map(|seed| {
            let (address, redeem_script) = multisig(1, &[LOCK, [seed; 32]]);
            (
                address,
                AddressInput::P2sh {
                    redeem_script,
                    signers: BTreeMap::from([(0, LOCK.as_slice())]),
                    checks: Some(2),
                },
            )
        })
        .into_iter()
        .collect();
    inputs.insert(p2pkh(&LOCK), AddressInput::P2pkh(LOCK.as_slice()));
    let signing = spending(&inputs)
        .sign_address_inputs_split(&inputs, &TEST_PLATFORM_V8)
        .unwrap();
    let full = round_trip(signing.into_raw(&TEST_PLATFORM_V8).unwrap());
    let witnesses = full.transition.address_witnesses();
    for (index, (address, slot)) in inputs.keys().zip(full.address_slots()).enumerate() {
        for (source, witness) in witnesses.iter().enumerate() {
            let signature = match witness {
                AddressWitness::P2pkh { signature } => signature,
                AddressWitness::P2sh { signatures, .. } => &signatures[0],
                _ => unreachable!(),
            };
            let mut candidate = witnesses[index].clone();
            match &mut candidate {
                AddressWitness::P2pkh { signature: target } => *target = signature.clone(),
                AddressWitness::P2sh { signatures, .. } => signatures[0] = signature.clone(),
                _ => unreachable!(),
            }
            assert_eq!(
                verify_address_entry(
                    &full.signed_part,
                    index,
                    address,
                    slot,
                    &candidate,
                    None,
                    &TEST_PLATFORM_V8
                )
                .is_ok(),
                source == index
            );
        }
    }
}
